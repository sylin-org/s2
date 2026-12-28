//! Native Windows Media Foundation H.264 video encoder (hardware-first AMF/NVENC/QSV MFT ladder
//! with inbox `CMSH264EncoderMFT` fallback), AAC-LC audio encoder (`AACMFTEncoder`),
//! native `IMFSourceReader` media demuxer/decoder (with `.wav` fast-path and bounded `ffmpeg`
//! fallback), and optional `ffmpeg` MP3 fallback.
//!
//! Zero external crates — uses direct Media Foundation COM/MFT APIs via `windows = "0.61"`,
//! with RAII buffer locks, leak-free `MFT_OUTPUT_DATA_BUFFER` and `MFTEnumEx` activation array
//! guards, and thread-local COM MTA initialization so sessions can be safely moved across worker
//! threads.

use crate::win32_util::{from_wide_slice, to_wide};
use s2_engine::display::{resize_rgb_aspect, rgb_to_gray};
use s2_engine::fmp4::{
    AacTrackConfig, H264TrackConfig, aac_lc_audio_specific_config, align_even_dims,
    annex_b_to_avcc, extract_sps_pps, f32_pcm_to_i16le_bytes, rgb24_to_nv12,
};
use s2_engine::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, HardwareAccel, MediaFileOpenOptions,
    MediaFilePacket, MediaFileProbe, MediaFileReaderSession, RawAudioChunk, RawDisplayImage,
    S2Error, VideoEncodeOptions, VideoEncoderSession, normalize_file_path, open_wav_media_reader,
    probe_wav_file,
};
use s2_spec::DisplayColorMode;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_NOTIMPL, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::MediaFoundation::{
    AACMFTEncoder, CMSH264EncoderMFT, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame,
    CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate, IMFAttributes, IMFMediaBuffer,
    IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFShutdown, IMFSourceReader, IMFTransform,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, METransformDrainComplete, METransformHaveOutput,
    METransformNeedInput, MF_E_INVALIDSTREAMNUMBER, MF_E_NO_EVENTS_AVAILABLE, MF_E_NOTACCEPTING,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT,
    MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, MF_MT_AAC_PAYLOAD_TYPE,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_MT_USER_DATA, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ANY_STREAM,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
    MFAudioFormat_AAC, MFAudioFormat_Float, MFAudioFormat_PCM, MFCreateAttributes,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSourceReaderFromURL,
    MFMediaType_Audio, MFMediaType_Video, MFSTARTUP_NOSOCKET, MFStartup,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoFormat_RGB32,
    MFVideoInterlace_Progressive, eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, PCWSTR};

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
            Err(format!(
                "CoInitializeEx failed with HRESULT 0x{:08X}",
                hr.0 as u32
            ))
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

/// Unpacks a Media Foundation `UINT64` attribute into `(hi, lo)` `u32` values.
#[inline]
const fn unpack_u32_pair(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
}

/// Leak-free RAII guard for the `IMFActivate*[]` array returned by `MFTEnumEx`, releasing
/// every COM interface pointer in the array before freeing the outer allocation via `CoTaskMemFree`.
struct OwnedActivateArray {
    ptr: *mut Option<IMFActivate>,
    count: usize,
}

impl OwnedActivateArray {
    fn enumerate_hw_h264() -> Result<Self, S2Error> {
        let in_nv12 = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let out_h264 = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: Media Foundation is initialized via `ensure_mf_and_com()`.
        // `MFTEnumEx` writes a COM-allocated array of `count` `IMFActivate` pointers,
        // which `OwnedActivateArray::drop` releases and frees via `CoTaskMemFree`.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&in_nv12),
                Some(&out_h264),
                &mut ptr,
                &mut count,
            )
        }
        .map_err(|e| S2Error::Adapter(format!("MFTEnumEx(HW H.264) failed: {e}")))?;

        Ok(Self {
            ptr,
            count: count as usize,
        })
    }

    fn activates(&self) -> &[Option<IMFActivate>] {
        if self.ptr.is_null() || self.count == 0 {
            &[]
        } else {
            // SAFETY: `MFTEnumEx` initialized `self.count` valid `Option<IMFActivate>` slots.
            unsafe { std::slice::from_raw_parts(self.ptr, self.count) }
        }
    }
}

impl Drop for OwnedActivateArray {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: Release every `IMFActivate` COM object before freeing the array with `CoTaskMemFree`.
            unsafe {
                let slice = std::slice::from_raw_parts_mut(self.ptr, self.count);
                for slot in slice.iter_mut() {
                    let _ = slot.take();
                }
                CoTaskMemFree(Some(self.ptr.cast::<c_void>()));
            }
        }
    }
}

fn read_activate_friendly_name(activate: &IMFActivate) -> String {
    // SAFETY: `IMFActivate` inherits `IMFAttributes`.
    let len = unsafe { activate.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) }.unwrap_or(0);
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let mut actual_len = 0u32;
    if unsafe {
        activate.GetString(
            &MFT_FRIENDLY_NAME_Attribute,
            &mut buf,
            Some(&mut actual_len),
        )
    }
    .is_ok()
    {
        from_wide_slice(&buf)
    } else {
        String::new()
    }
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
        unsafe { buffer.SetCurrentLength(byte_len) }.map_err(|e| {
            S2Error::Adapter(format!("IMFMediaBuffer::SetCurrentLength failed: {e}"))
        })?;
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
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(|e| {
        S2Error::Adapter(format!("IMFSample::ConvertToContiguousBuffer failed: {e}"))
    })?;
    let locked = MfBufferLock::lock(&buffer)?;
    Ok(locked.as_slice().to_vec())
}

fn query_output_stream_mode(
    mft: &IMFTransform,
    min_buf_bytes: u32,
) -> Result<(bool, u32), S2Error> {
    // SAFETY: `mft` has both input and output media types configured on stream 0.
    let info = unsafe { mft.GetOutputStreamInfo(0) }
        .map_err(|e| S2Error::Adapter(format!("IMFTransform::GetOutputStreamInfo failed: {e}")))?;
    let provides_flags =
        (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
    let mft_provides_samples = (info.dwFlags & provides_flags) != 0;
    let buf_size = info.cbSize.max(min_buf_bytes);
    Ok((mft_provides_samples, buf_size))
}

fn read_blob_attribute(media_type: &IMFMediaType, key: &windows::core::GUID) -> Option<Vec<u8>> {
    // SAFETY: `media_type` inherits `IMFAttributes`; `GetBlobSize` + `GetBlob` copy the attribute bytes.
    let size = unsafe { media_type.GetBlobSize(key) }.ok()? as usize;
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    unsafe { media_type.GetBlob(key, &mut buf, None) }.ok()?;
    Some(buf)
}

/// Serializes hardware MFT COM activation, bootstrap configuration, and `IMFShutdown::Shutdown`
/// teardown across threads. Vendor hardware MFT DLLs (notably AMD `amfrt64.dll`) maintain
/// process-global state that can fault (`0xc0000005`) if two threads concurrently activate or
/// shut down separate hardware MFT instances; steady-state `encode_rgb` never acquires this lock.
static HW_MFT_LIFECYCLE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Wrapper marking an owned `IMFTransform` + optional `ICodecAPI` / `IMFMediaEventGenerator`
/// as `Send` for exclusive `&mut self` use across MTA worker threads.
struct SendMft {
    mft: IMFTransform,
    codec_api: Option<ICodecAPI>,
    event_gen: Option<IMFMediaEventGenerator>,
    is_hw: bool,
}

impl Drop for SendMft {
    fn drop(&mut self) {
        // Release secondary COM interface wrappers before shutting down the MFT.
        self.codec_api = None;
        self.event_gen = None;
        if self.is_hw {
            let _guard = HW_MFT_LIFECYCLE_LOCK
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Ok(shutdown) = self.mft.cast::<IMFShutdown>() {
                // SAFETY: Releases GPU encoder resources cleanly on teardown (0% idle load).
                unsafe {
                    let _ = shutdown.Shutdown();
                }
            }
        }
    }
}

// SAFETY: Media Foundation encoder MFTs are free/both-threaded in-proc COM objects. All methods
// on `MfH264Encoder` and `MfAacEncoder` that touch `mft`, `codec_api`, or `event_gen` require
// `&mut self` (never concurrent `&self`), and invoke `ensure_mf_and_com()`.
unsafe impl Send for SendMft {}

// ============================================================================
// 1. Hardware-First Windows Media Foundation H.264 Encoder Ladder
// ============================================================================

/// Maps a Windows Media Foundation hardware H.264 MFT friendly name to a canonical S² backend label.
pub fn classify_hw_h264_backend_name(friendly_name: &str) -> &'static str {
    let low = friendly_name.to_ascii_lowercase();
    if low.contains("amd") || low.contains("amf") {
        "windows/mf-h264-amf"
    } else if low.contains("nvidia") || low.contains("nvenc") {
        "windows/mf-h264-nvenc"
    } else if low.contains("intel") || low.contains("qsv") || low.contains("quick sync") {
        "windows/mf-h264-qsv"
    } else {
        "windows/mf-hw-h264"
    }
}

static HW_H264_MFTS_ONCE: OnceLock<Vec<&'static str>> = OnceLock::new();

/// Performs a cached one-time `MFTEnumEx` probe of hardware-accelerated Windows H.264 MFTs
/// (AMD AMF, NVIDIA NVENC, Intel QuickSync, or generic hardware MFT) ordered by Windows merit.
pub fn probe_windows_hw_h264_mfts() -> &'static [&'static str] {
    HW_H264_MFTS_ONCE
        .get_or_init(|| {
            if ensure_mf_and_com().is_err() {
                return Vec::new();
            }
            let Ok(array) = OwnedActivateArray::enumerate_hw_h264() else {
                return Vec::new();
            };
            let mut backends = Vec::new();
            for activate in array.activates().iter().flatten() {
                let friendly = read_activate_friendly_name(activate);
                let label = classify_hw_h264_backend_name(&friendly);
                if !backends.contains(&label) {
                    backends.push(label);
                }
            }
            backends
        })
        .as_slice()
}

/// Computes target H.264 bitrate in bits per second from explicit `bitrate_kbps` or adaptive defaults.
#[inline]
fn resolve_h264_bitrate_bps(enc_w: u32, enc_h: u32, fps: u32, bitrate_kbps: Option<u32>) -> u32 {
    match bitrate_kbps {
        Some(kbps) => u64::from(kbps.max(1))
            .saturating_mul(1_000)
            .clamp(100_000, 100_000_000) as u32,
        None => ((u64::from(enc_w) * u64::from(enc_h) * u64::from(fps)) / 4)
            .clamp(500_000, 12_000_000) as u32,
    }
}

/// Native Windows Media Foundation H.264 video encoder (`windows/mf-h264-*` hardware MFT or
/// inbox software `CMSH264EncoderMFT` `windows/mf-h264`).
///
/// Accepts packed RGB24 frames, converts to BT.709 limited-range NV12, encodes via either an
/// unlocked asynchronous/synchronous hardware H.264 MFT (AMD AMF, NVIDIA NVENC, Intel QSV) or
/// the built-in `CMSH264EncoderMFT` with low-latency tuning, and outputs AVCC length-prefixed
/// access units.
pub struct MfH264Encoder {
    inner: SendMft,
    backend_name: &'static str,
    width: u32,
    height: u32,
    fps: u32,
    mft_provides_samples: bool,
    output_buf_size: u32,
    pts_100ns: i64,
    track_config: H264TrackConfig,
    pending_durations_90k: VecDeque<u32>,
    pending_outputs: VecDeque<EncodedVideoChunk>,
    async_need_input: u32,
    async_have_output: u32,
    async_drain_complete: bool,
}

impl MfH264Encoder {
    /// Creates and configures the built-in software Windows Media Foundation H.264 encoder
    /// (`windows/mf-h264`) for `(width, height, fps)`.
    #[cfg(test)]
    pub fn new(width: u32, height: u32, fps: u32) -> Result<Self, S2Error> {
        Self::new_software(width, height, fps, None)
    }

    /// Creates and configures an H.264 encoder honoring `VideoEncodeOptions` (`hw` preference and
    /// optional `bitrate_kbps`), probing hardware MFTs ahead of software `CMSH264EncoderMFT`.
    pub fn new_with_options(opts: VideoEncodeOptions) -> Result<Self, S2Error> {
        ensure_mf_and_com()?;

        if opts.width == 0 || opts.height == 0 {
            return Err(S2Error::Adapter(format!(
                "invalid H.264 video dimensions ({}x{})",
                opts.width, opts.height
            )));
        }

        if opts.hw == HardwareAccel::Off {
            return Self::new_software(opts.width, opts.height, opts.fps, opts.bitrate_kbps);
        }

        let mut hw_errors: Vec<String> = Vec::new();
        {
            let _hw_lifecycle_guard = HW_MFT_LIFECYCLE_LOCK
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            match OwnedActivateArray::enumerate_hw_h264() {
                Ok(array) => {
                    let activates = array.activates();
                    if activates.is_empty() {
                        hw_errors.push("MFTEnumEx found 0 hardware H.264 encoder MFTs".into());
                    } else {
                        for activate in activates.iter().flatten() {
                            let friendly = read_activate_friendly_name(activate);
                            let backend_name = classify_hw_h264_backend_name(&friendly);
                            // SAFETY: `activate` is a valid `IMFActivate` returned by `MFTEnumEx`.
                            match unsafe { activate.ActivateObject::<IMFTransform>() } {
                                Ok(mft) => {
                                    match Self::configure_mft(
                                        mft,
                                        backend_name,
                                        true,
                                        opts.width,
                                        opts.height,
                                        opts.fps,
                                        opts.bitrate_kbps,
                                    ) {
                                        Ok(enc) => return Ok(enc),
                                        Err(err) => {
                                            let label = if friendly.is_empty() {
                                                backend_name.to_owned()
                                            } else {
                                                format!("{backend_name} ({friendly})")
                                            };
                                            hw_errors.push(format!("{label}: {err}"));
                                        }
                                    }
                                }
                                Err(err) => {
                                    hw_errors.push(format!(
                                        "{backend_name} ActivateObject failed: {err}"
                                    ));
                                }
                            }
                        }
                    }
                }
                Err(err) => hw_errors.push(err.to_string()),
            }
        }

        if opts.hw == HardwareAccel::On {
            let detail = if hw_errors.is_empty() {
                "no hardware H.264 MFT available on this host".to_owned()
            } else {
                hw_errors.join("; ")
            };
            return Err(S2Error::CapabilityUnavailable {
                namespace: "media.codec.h264".into(),
                host: "windows".into(),
                reason: format!(
                    "hardware H.264 encoder requested (`hw=on`), but no hardware MFT succeeded: {detail}"
                ),
                siblings: vec!["windows/mf-h264".into()],
            });
        }

        // `HardwareAccel::Auto`: transparently fall back to inbox software `CMSH264EncoderMFT`.
        Self::new_software(opts.width, opts.height, opts.fps, opts.bitrate_kbps)
    }

    fn new_software(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: Option<u32>,
    ) -> Result<Self, S2Error> {
        ensure_mf_and_com()?;
        if width == 0 || height == 0 {
            return Err(S2Error::Adapter(format!(
                "invalid H.264 video dimensions ({width}x{height})"
            )));
        }

        // SAFETY: COM + MF are initialized; `CMSH264EncoderMFT` is built into Windows 10/11.
        let mft: IMFTransform =
            unsafe { CoCreateInstance(&CMSH264EncoderMFT, None, CLSCTX_INPROC_SERVER) }.map_err(
                |e| S2Error::Adapter(format!("CoCreateInstance(CMSH264EncoderMFT) failed: {e}")),
            )?;

        Self::configure_mft(
            mft,
            "windows/mf-h264",
            false,
            width,
            height,
            fps,
            bitrate_kbps,
        )
    }

    fn configure_mft(
        mft: IMFTransform,
        backend_name: &'static str,
        is_hw: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: Option<u32>,
    ) -> Result<Self, S2Error> {
        let fps = fps.clamp(1, 120);
        let (enc_w, enc_h) = align_even_dims(width, height);
        let target_bitrate = resolve_h264_bitrate_bps(enc_w, enc_h, fps, bitrate_kbps);

        // 0. Check for asynchronous MFT (`MF_TRANSFORM_ASYNC == 1`) and unlock it cleanly.
        let event_gen = if let Ok(attrs) = unsafe { mft.GetAttributes() } {
            let is_async = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0;
            if is_async {
                // SAFETY: Unlocking an async MFT is required before invoking `SetOutputType`/`ProcessInput`.
                unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }.map_err(|e| {
                    S2Error::Adapter(format!(
                        "{backend_name}: failed to set MF_TRANSFORM_ASYNC_UNLOCK: {e}"
                    ))
                })?;
                let ev_gen: IMFMediaEventGenerator = mft.cast().map_err(|e| {
                    S2Error::Adapter(format!(
                        "{backend_name}: async MFT missing IMFMediaEventGenerator: {e}"
                    ))
                })?;
                Some(ev_gen)
            } else {
                None
            }
        } else {
            None
        };

        // 1. Configure OUTPUT type FIRST (required by Windows H.264 MFTs).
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
                out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))?;
                out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
                mft.SetOutputType(0, &out_type, 0)?;
            }
            Ok(())
        })()
        .map_err(|e| {
            S2Error::Adapter(format!(
                "{backend_name} SetOutputType({enc_w}x{enc_h}@{fps}fps, {target_bitrate} bps) failed: {e}"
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
                in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))?;
                mft.SetInputType(0, &in_type, 0)?;
            }
            Ok(())
        })()
        .map_err(|e| {
            S2Error::Adapter(format!(
                "{backend_name} SetInputType(NV12 {enc_w}x{enc_h}@{fps}fps) failed: {e}"
            ))
        })?;

        // 3. Best-effort low-latency & GOP tuning via ICodecAPI.
        let codec_api: Option<ICodecAPI> = mft.cast().ok();
        if let Some(ref api) = codec_api {
            let low_latency = VARIANT::from(true);
            let gop_size = VARIANT::from(fps.max(1));
            // SAFETY: Best-effort codec hints; ignore failures if encoder variant rejects them.
            unsafe {
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &low_latency);
                let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &gop_size);
            }
        }

        // 4. Notify streaming start.
        // SAFETY: Both messages are standard MFT lifecycle transitions; some HW MFTs return
        // `E_NOTIMPL` on `BEGIN_STREAMING`, which is safe to ignore.
        let begin_res = unsafe { mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) };
        if let Err(e) = begin_res
            && e.code() != E_NOTIMPL
        {
            return Err(S2Error::Adapter(format!(
                "{backend_name} BEGIN_STREAMING failed: {e}"
            )));
        }
        unsafe { mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) }
            .map_err(|e| S2Error::Adapter(format!("{backend_name} START_OF_STREAM failed: {e}")))?;

        let min_buf = enc_w.saturating_mul(enc_h).max(256 * 1024);
        let (mft_provides_samples, output_buf_size) = query_output_stream_mode(&mft, min_buf)?;

        let mut encoder = Self {
            inner: SendMft {
                mft,
                codec_api,
                event_gen,
                is_hw,
            },
            backend_name,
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
            async_need_input: 0,
            async_have_output: 0,
            async_drain_complete: false,
        };

        // 5. Extract SPS/PPS immediately so `track_config()` is valid before `Fmp4Muxer::init_segment()`.
        encoder.populate_sps_pps()?;

        Ok(encoder)
    }

    fn is_async(&self) -> bool {
        self.inner.event_gen.is_some()
    }

    fn poll_async_event(&mut self, blocking: bool) -> Result<bool, S2Error> {
        let Some(ref event_gen) = self.inner.event_gen else {
            return Ok(false);
        };
        let flags = if blocking {
            MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)
        } else {
            MF_EVENT_FLAG_NO_WAIT
        };
        // SAFETY: `event_gen` is owned by `self.inner` and exclusively borrowed via `&mut self`.
        let ev = match unsafe { event_gen.GetEvent(flags) } {
            Ok(ev) => ev,
            Err(e) if !blocking && e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(false),
            Err(e) => {
                return Err(S2Error::Adapter(format!(
                    "{}: IMFMediaEventGenerator::GetEvent failed: {e}",
                    self.backend_name
                )));
            }
        };

        // Check event HRESULT status first so asynchronous driver errors fail honestly.
        if let Err(status_err) = unsafe { ev.GetStatus() } {
            return Err(S2Error::Adapter(format!(
                "{}: async MFT event error: {status_err}",
                self.backend_name
            )));
        }

        let ev_type = unsafe { ev.GetType() }.map_err(|e| {
            S2Error::Adapter(format!(
                "{}: IMFMediaEvent::GetType failed: {e}",
                self.backend_name
            ))
        })?;

        if ev_type == METransformNeedInput.0 as u32 {
            self.async_need_input = self.async_need_input.saturating_add(1);
        } else if ev_type == METransformHaveOutput.0 as u32 {
            self.async_have_output = self.async_have_output.saturating_add(1);
        } else if ev_type == METransformDrainComplete.0 as u32 {
            self.async_drain_complete = true;
        }
        Ok(true)
    }

    fn poll_all_pending_async_events(&mut self) -> Result<(), S2Error> {
        for _ in 0..128 {
            if !self.poll_async_event(false)? {
                break;
            }
        }
        Ok(())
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
        // Software `CMSH264EncoderMFT` populates an accurate `MF_MT_MPEG_SEQUENCE_HEADER`
        // immediately after `SetOutputType`. Hardware MFTs (notably AMD AMF) often expose a
        // stale pre-encode placeholder header that does NOT match the bitstream emitted after
        // `ICodecAPI` tuning (`CODECAPI_AVLowLatencyMode`), causing Chrome MSE / FFmpeg to fail
        // on MB (0,0). For hardware MFTs, always extract the real inline SPS/PPS from bootstrap
        // frame 0.
        if !self.inner.is_hw
            && let Some((sps, pps)) = self.read_sps_pps_from_current_output_type()
        {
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

        let max_bootstrap_frames = if self.is_async() { 4_i64 } else { 8_i64 };

        for idx in 0..max_bootstrap_frames {
            let sample =
                create_sample_from_bytes(&blank_nv12, idx * frame_dur_100ns, frame_dur_100ns)?;

            if self.is_async() {
                self.wait_async_need_input_collecting(&mut found_sps, &mut found_pps)?;
                self.async_need_input = self.async_need_input.saturating_sub(1);
                unsafe { self.inner.mft.ProcessInput(0, &sample, 0) }.map_err(|e| {
                    S2Error::Adapter(format!(
                        "{}: bootstrap ProcessInput failed: {e}",
                        self.backend_name
                    ))
                })?;
                // Wait briefly for at least one event (either HaveOutput or NeedInput).
                let _ = self.poll_async_event(true)?;
                self.poll_all_pending_async_events()?;
            } else {
                // SAFETY: Valid NV12 sample matching configured input type.
                let _ = unsafe { self.inner.mft.ProcessInput(0, &sample, 0) };
            }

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

        // For async hardware MFTs (e.g. AMD AMF), always drain to `METransformDrainComplete`
        // before `MFT_MESSAGE_COMMAND_FLUSH` so the driver's async encode thread is quiescent
        // (flushing mid-flight on AMD AMF can race inside `amfrt64.dll`).
        if self.is_async() {
            self.async_drain_complete = false;
            unsafe {
                let _ = self.inner.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            }
            for _ in 0..64 {
                for annex_b in self.drain_raw_outputs()? {
                    let (sps, pps) = extract_sps_pps(&annex_b);
                    if found_sps.is_none() {
                        found_sps = sps;
                    }
                    if found_pps.is_none() {
                        found_pps = pps;
                    }
                }
                if self.async_drain_complete {
                    break;
                }
                if !self.poll_async_event(true)? {
                    break;
                }
            }
        }

        // Flush bootstrap state so real user frames begin cleanly with an IDR at PTS = 0.
        unsafe {
            let _ = self.inner.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
        if self.is_async() {
            let _ = self.poll_all_pending_async_events();
            self.async_need_input = 0;
            self.async_have_output = 0;
            self.async_drain_complete = false;
        }
        unsafe {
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
            _ => Err(S2Error::Adapter(format!(
                "{} failed to produce valid SPS/PPS sequence headers",
                self.backend_name
            ))),
        }
    }

    fn wait_async_need_input_collecting(
        &mut self,
        found_sps: &mut Option<Vec<u8>>,
        found_pps: &mut Option<Vec<u8>>,
    ) -> Result<(), S2Error> {
        self.poll_all_pending_async_events()?;
        for _ in 0..128 {
            if self.async_have_output > 0 {
                for annex_b in self.drain_raw_outputs()? {
                    let (sps, pps) = extract_sps_pps(&annex_b);
                    if found_sps.is_none() {
                        *found_sps = sps;
                    }
                    if found_pps.is_none() {
                        *found_pps = pps;
                    }
                }
            }
            if self.async_need_input > 0 {
                return Ok(());
            }
            self.poll_async_event(true)?;
        }
        Err(S2Error::Adapter(format!(
            "{}: async MFT did not emit METransformNeedInput during bootstrap",
            self.backend_name
        )))
    }

    fn handle_stream_change(&mut self) -> Result<(), S2Error> {
        // SAFETY: On `MF_E_TRANSFORM_STREAM_CHANGE`, query the updated available output type
        // (index 0) and re-apply it via `SetOutputType`, then refresh output stream info.
        let new_type = unsafe { self.inner.mft.GetOutputAvailableType(0, 0) }
            .or_else(|_| unsafe { self.inner.mft.GetOutputCurrentType(0) })
            .map_err(|e| {
                S2Error::Adapter(format!(
                    "{} stream change GetOutputType failed: {e}",
                    self.backend_name
                ))
            })?;
        unsafe { self.inner.mft.SetOutputType(0, &new_type, 0) }.map_err(|e| {
            S2Error::Adapter(format!(
                "{} stream change SetOutputType failed: {e}",
                self.backend_name
            ))
        })?;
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

    fn process_one_output(&mut self) -> Result<Option<Vec<u8>>, S2Error> {
        for _ in 0..4 {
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
                        return Ok(if bytes.is_empty() { None } else { Some(bytes) });
                    }
                    return Ok(None);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.handle_stream_change()?;
                    continue;
                }
                Err(e) => {
                    return Err(S2Error::Adapter(format!(
                        "{} ProcessOutput failed: {e}",
                        self.backend_name
                    )));
                }
            }
        }
        Ok(None)
    }

    fn drain_raw_outputs(&mut self) -> Result<Vec<Vec<u8>>, S2Error> {
        let mut out_packets = Vec::new();
        if self.is_async() {
            self.poll_all_pending_async_events()?;
            for _ in 0..64 {
                if self.async_have_output == 0 {
                    break;
                }
                self.async_have_output = self.async_have_output.saturating_sub(1);
                if let Some(bytes) = self.process_one_output()? {
                    out_packets.push(bytes);
                }
                self.poll_all_pending_async_events()?;
            }
            return Ok(out_packets);
        }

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
                        "{} ProcessOutput failed: {e}",
                        self.backend_name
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
        self.backend_name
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

        if self.is_async() {
            self.poll_all_pending_async_events()?;
            if self.async_have_output > 0 {
                self.drain_encoded_chunks(dur_90k)?;
            }
            for _ in 0..128 {
                if self.async_have_output > 0 {
                    self.drain_encoded_chunks(dur_90k)?;
                }
                if self.async_need_input > 0 {
                    break;
                }
                self.poll_async_event(true)?;
            }
            if self.async_need_input == 0 {
                return Err(S2Error::Adapter(format!(
                    "{}: async MFT did not emit METransformNeedInput",
                    self.backend_name
                )));
            }
            self.async_need_input -= 1;
            unsafe { self.inner.mft.ProcessInput(0, &sample, 0) }.map_err(|e| {
                S2Error::Adapter(format!("{} ProcessInput failed: {e}", self.backend_name))
            })?;
            self.drain_encoded_chunks(dur_90k)?;
            return Ok(self.pending_outputs.pop_front());
        }

        // Synchronous MFT path: feed input; if MFT is full (`MF_E_NOTACCEPTING`), drain first then retry once.
        let feed_res = unsafe { self.inner.mft.ProcessInput(0, &sample, 0) };
        match feed_res {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                self.drain_encoded_chunks(dur_90k)?;
                unsafe { self.inner.mft.ProcessInput(0, &sample, 0) }.map_err(|e2| {
                    S2Error::Adapter(format!(
                        "{} ProcessInput retry failed: {e2}",
                        self.backend_name
                    ))
                })?;
            }
            Err(e) => {
                return Err(S2Error::Adapter(format!(
                    "{} ProcessInput failed: {e}",
                    self.backend_name
                )));
            }
        }

        self.drain_encoded_chunks(dur_90k)?;
        Ok(self.pending_outputs.pop_front())
    }

    fn flush(&mut self) -> Result<Vec<EncodedVideoChunk>, S2Error> {
        ensure_mf_and_com()?;

        let default_dur = (H264_TIMESCALE / self.fps.max(1)).max(1);
        if self.is_async() {
            self.async_drain_complete = false;
            // SAFETY: Signals end-of-stream drain to emit any buffered video frames.
            unsafe {
                let _ = self.inner.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            }
            for _ in 0..256 {
                self.drain_encoded_chunks(default_dur)?;
                if self.async_drain_complete {
                    break;
                }
                if !self.poll_async_event(true)? {
                    break;
                }
            }
            self.drain_encoded_chunks(default_dur)?;
            return Ok(self.pending_outputs.drain(..).collect());
        }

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
            unsafe { CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER) }.map_err(
                |e| S2Error::Adapter(format!("CoCreateInstance(AACMFTEncoder) failed: {e}")),
            )?;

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
                out_type.SetUINT32(
                    &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                    AAC_DEFAULT_AVG_BYTES_PER_SEC,
                )?;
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
            .unwrap_or_else(|| {
                aac_lc_audio_specific_config(mft_sample_rate, mft_channels).to_vec()
            });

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
                event_gen: None,
                is_hw: false,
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
        let dur_100ns = ((AAC_FRAME_SAMPLES as i64) * 10_000_000) / i64::from(self.mft_sample_rate);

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
// 4. Native Windows Media Foundation `IMFSourceReader` + `ffmpeg` Fallback
// ============================================================================

const TARGET_AUDIO_SR: u32 = 48_000;
const TARGET_AUDIO_CH: u16 = 2;
const FFMPEG_AUDIO_CHUNK_FRAMES: usize = 1024;

/// Wrapper marking an owned `IMFSourceReader` as `Send` for exclusive `&mut self` access
/// across MTA worker threads.
struct SendSourceReader {
    reader: IMFSourceReader,
}

// SAFETY: `IMFSourceReader` is a free-threaded Windows Media Foundation COM object. All methods
// on `MfSourceReaderSession` require `&mut self` (never concurrent `&self`) and invoke
// `ensure_mf_and_com()`.
unsafe impl Send for SendSourceReader {}

fn is_wav_file_candidate(normalized_path: &str) -> bool {
    let low = normalized_path.to_ascii_lowercase();
    if low.ends_with(".wav") || low.ends_with(".wave") {
        return true;
    }
    if let Ok(mut file) = std::fs::File::open(normalized_path) {
        let mut hdr = [0u8; 12];
        if file.read_exact(&mut hdr).is_ok() && &hdr[0..4] == b"RIFF" && &hdr[8..12] == b"WAVE" {
            return true;
        }
    }
    false
}

fn file_display_label(normalized_path: &str) -> String {
    Path::new(normalized_path)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(normalized_path)
        .to_owned()
}

fn create_mf_source_reader(normalized_path: &str) -> Result<IMFSourceReader, S2Error> {
    ensure_mf_and_com()?;

    let mut attrs: Option<IMFAttributes> = None;
    // SAFETY: Standard Media Foundation attribute store creation.
    unsafe { MFCreateAttributes(&mut attrs, 1) }
        .map_err(|e| S2Error::Adapter(format!("MFCreateAttributes(SourceReader) failed: {e}")))?;
    let attrs = attrs
        .ok_or_else(|| S2Error::Adapter("MFCreateAttributes returned null IMFAttributes".into()))?;

    // Enable inbox Color Converter DSP so decoded YUV video streams (H.264/HEVC/WMV)
    // can be delivered directly as uncompressed `MFVideoFormat_RGB32`.
    // SAFETY: Valid `IMFAttributes` instance.
    let _ = unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) };

    let wide_url = to_wide(normalized_path);
    // SAFETY: `wide_url` is NUL-terminated UTF-16 and `attrs` is a valid `IMFAttributes`.
    unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide_url.as_ptr()), &attrs) }.map_err(|e| {
        S2Error::Adapter(format!(
            "MFCreateSourceReaderFromURL(`{normalized_path}`) failed: {e}"
        ))
    })
}

fn read_video_type_geometry(media_type: &IMFMediaType) -> (Option<u32>, Option<u32>, Option<f32>) {
    let (width, height) = unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }
        .ok()
        .map(unpack_u32_pair)
        .filter(|&(w, h)| w > 0 && h > 0)
        .map_or((None, None), |(w, h)| (Some(w), Some(h)));

    let fps = unsafe { media_type.GetUINT64(&MF_MT_FRAME_RATE) }
        .ok()
        .map(unpack_u32_pair)
        .and_then(|(num, den)| {
            if num > 0 && den > 0 {
                let f = (f64::from(num) / f64::from(den)) as f32;
                (f.is_finite() && f > 0.0).then_some(f)
            } else {
                None
            }
        });

    (width, height, fps)
}

fn read_video_stride(media_type: &IMFMediaType, width: u32) -> i32 {
    if let Ok(raw) = unsafe { media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
        let signed = raw as i32;
        if signed != 0 {
            return signed;
        }
    }
    (width as i32).saturating_mul(4)
}

fn read_audio_type_params(media_type: &IMFMediaType) -> (Option<u32>, Option<u16>) {
    let sr = unsafe { media_type.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }
        .ok()
        .filter(|&v| v > 0);
    let ch = unsafe { media_type.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }
        .ok()
        .and_then(|v| u16::try_from(v).ok())
        .filter(|&v| v > 0);
    (sr, ch)
}

fn inspect_mf_source_reader(
    reader: &IMFSourceReader,
) -> Result<(MediaFileProbe, Option<u32>, Option<u32>), S2Error> {
    let mut video_stream_idx: Option<u32> = None;
    let mut audio_stream_idx: Option<u32> = None;
    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut fps: Option<f32> = None;
    let mut sample_rate_hz: Option<u32> = None;
    let mut channels: Option<u16> = None;

    // Enumerate concrete numeric stream indices so `ReadSample(MF_SOURCE_READER_ANY_STREAM)`
    // can dispatch packets directly by `actual_stream_index`.
    for idx in 0..64u32 {
        // SAFETY: `reader` is a valid `IMFSourceReader`.
        let native = match unsafe { reader.GetNativeMediaType(idx, 0) } {
            Ok(mt) => mt,
            Err(e) if e.code() == MF_E_INVALIDSTREAMNUMBER => break,
            Err(_) => continue,
        };
        let Ok(major) = (unsafe { native.GetGUID(&MF_MT_MAJOR_TYPE) }) else {
            continue;
        };
        if major == MFMediaType_Video && video_stream_idx.is_none() {
            video_stream_idx = Some(idx);
            let (w, h, f) = read_video_type_geometry(&native);
            width = w;
            height = h;
            fps = f;
        } else if major == MFMediaType_Audio && audio_stream_idx.is_none() {
            audio_stream_idx = Some(idx);
            let (sr, ch) = read_audio_type_params(&native);
            sample_rate_hz = sr;
            channels = ch;
        }
    }

    // Fallback to MF logical first-stream selectors if numeric scan missed a virtual stream.
    if video_stream_idx.is_none()
        && let Ok(vtype) =
            unsafe { reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0) }
    {
        video_stream_idx = Some(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32);
        let (w, h, f) = read_video_type_geometry(&vtype);
        width = w;
        height = h;
        fps = f;
    }
    if audio_stream_idx.is_none()
        && let Ok(atype) =
            unsafe { reader.GetNativeMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0) }
    {
        audio_stream_idx = Some(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32);
        let (sr, ch) = read_audio_type_params(&atype);
        sample_rate_hz = sr;
        channels = ch;
    }

    let has_video = video_stream_idx.is_some();
    let has_audio = audio_stream_idx.is_some();
    if !has_video && !has_audio {
        return Err(S2Error::Adapter(
            "IMFSourceReader found neither video nor audio streams".into(),
        ));
    }

    let probe = MediaFileProbe {
        has_video,
        has_audio,
        width,
        height,
        fps,
        sample_rate_hz,
        channels,
        backend: "windows/mf-source-reader".into(),
    };
    Ok((probe, video_stream_idx, audio_stream_idx))
}

fn bgrx_to_rgb24(src: &[u8], width: u32, height: u32, stride: i32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let abs_stride = stride.unsigned_abs() as usize;
    let row_bytes = w.saturating_mul(4);
    let mut rgb = vec![0u8; w.saturating_mul(h).saturating_mul(3)];
    if w == 0 || h == 0 || abs_stride < row_bytes {
        return rgb;
    }

    let bottom_up = stride < 0;
    for y in 0..h {
        let src_row_idx = if bottom_up { h - 1 - y } else { y };
        let src_row_off = src_row_idx.saturating_mul(abs_stride);
        if src_row_off + row_bytes > src.len() {
            break;
        }
        let src_row = &src[src_row_off..src_row_off + row_bytes];
        let dst_row = &mut rgb[y * w * 3..(y + 1) * w * 3];
        for (px_src, px_dst) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
        {
            px_dst[0] = px_src[2]; // R
            px_dst[1] = px_src[1]; // G
            px_dst[2] = px_src[0]; // B
        }
    }
    rgb
}

fn apply_video_transforms(
    label: &str,
    rgb: Vec<u8>,
    native_width: u32,
    native_height: u32,
    target_width: Option<u32>,
    color_mode: DisplayColorMode,
) -> RawDisplayImage {
    let (width, height, mut rgb) = if let Some(tw) = target_width
        && tw > 0
        && tw < native_width
    {
        resize_rgb_aspect(&rgb, native_width, native_height, tw)
    } else {
        (native_width, native_height, rgb)
    };

    if color_mode == DisplayColorMode::Gray {
        let gray = rgb_to_gray(&rgb);
        let mut rgb_gray = Vec::with_capacity(gray.len() * 3);
        for g in gray {
            rgb_gray.push(g);
            rgb_gray.push(g);
            rgb_gray.push(g);
        }
        rgb = rgb_gray;
    }

    RawDisplayImage {
        monitor_id: label.to_owned(),
        width,
        height,
        native_width,
        native_height,
        rgb,
    }
}

fn bytes_to_f32le_samples(bytes: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for &chunk in bytes.as_chunks::<4>().0 {
        let v = f32::from_le_bytes(chunk);
        out.push(if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) });
    }
    out
}

struct MfSourceReaderSession {
    inner: SendSourceReader,
    label: String,
    probe: MediaFileProbe,
    video_stream_idx: Option<u32>,
    audio_stream_idx: Option<u32>,
    video_width: u32,
    video_height: u32,
    video_stride: i32,
    audio_actual_sr: u32,
    audio_actual_ch: u16,
    target_width: Option<u32>,
    color_mode: DisplayColorMode,
    loop_media: bool,
    video_eos: bool,
    audio_eos: bool,
    loop_epoch: Option<(Instant, u64)>,
    packets_this_pass: u64,
}

impl MfSourceReaderSession {
    fn open(opts: MediaFileOpenOptions) -> Result<Self, S2Error> {
        let reader = create_mf_source_reader(&opts.path)?;
        let (probe, discovered_v, discovered_a) = inspect_mf_source_reader(&reader)?;

        let want_video = opts.want_video && discovered_v.is_some();
        let want_audio = opts.want_audio && discovered_a.is_some();

        // Deselect all streams first so unwanted tracks (subtitles, secondary audio) are ignored.
        // SAFETY: `reader` is a valid `IMFSourceReader`.
        let _ = unsafe { reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false) };

        let mut video_width = probe.width.unwrap_or(0);
        let mut video_height = probe.height.unwrap_or(0);
        let mut video_stride = (video_width as i32).saturating_mul(4);

        let video_stream_idx = if want_video {
            let vidx = discovered_v.unwrap();
            unsafe { reader.SetStreamSelection(vidx, true) }.map_err(|e| {
                S2Error::Adapter(format!(
                    "IMFSourceReader select video stream {vidx} failed: {e}"
                ))
            })?;

            let rgb32_type = unsafe { MFCreateMediaType() }.map_err(|e| {
                S2Error::Adapter(format!("MFCreateMediaType(RGB32 decode) failed: {e}"))
            })?;
            (|| -> windows::core::Result<()> {
                unsafe {
                    rgb32_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                    rgb32_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                    reader.SetCurrentMediaType(vidx, None, &rgb32_type)?;
                }
                Ok(())
            })()
            .map_err(|e| {
                S2Error::Adapter(format!(
                    "IMFSourceReader SetCurrentMediaType(RGB32) on `{}` failed: {e}",
                    opts.path
                ))
            })?;

            if let Ok(cur_vtype) = unsafe { reader.GetCurrentMediaType(vidx) } {
                let (w, h, _) = read_video_type_geometry(&cur_vtype);
                if let Some(w) = w {
                    video_width = w;
                }
                if let Some(h) = h {
                    video_height = h;
                }
                video_stride = read_video_stride(&cur_vtype, video_width);
            }
            Some(vidx)
        } else {
            None
        };

        let mut audio_actual_sr = probe.sample_rate_hz.unwrap_or(TARGET_AUDIO_SR);
        let mut audio_actual_ch = probe.channels.unwrap_or(TARGET_AUDIO_CH);

        let audio_stream_idx = if want_audio {
            let aidx = discovered_a.unwrap();
            unsafe { reader.SetStreamSelection(aidx, true) }.map_err(|e| {
                S2Error::Adapter(format!(
                    "IMFSourceReader select audio stream {aidx} failed: {e}"
                ))
            })?;

            // First try configuring 48 kHz stereo 32-bit float directly; if the decoder does
            // not insert an internal resampler, fall back to native float32 and normalize in Rust.
            let target_float = unsafe { MFCreateMediaType() }.map_err(|e| {
                S2Error::Adapter(format!("MFCreateMediaType(Float32 decode) failed: {e}"))
            })?;
            let set_48k_res = (|| -> windows::core::Result<()> {
                unsafe {
                    target_float.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    target_float.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                    target_float.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
                    target_float.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, TARGET_AUDIO_SR)?;
                    target_float
                        .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(TARGET_AUDIO_CH))?;
                    let block_align = u32::from(TARGET_AUDIO_CH) * 4;
                    target_float.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
                    target_float.SetUINT32(
                        &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                        TARGET_AUDIO_SR * block_align,
                    )?;
                    reader.SetCurrentMediaType(aidx, None, &target_float)?;
                }
                Ok(())
            })();

            if set_48k_res.is_err() {
                let native_float = unsafe { MFCreateMediaType() }.map_err(|e| {
                    S2Error::Adapter(format!("MFCreateMediaType(Float32 fallback) failed: {e}"))
                })?;
                (|| -> windows::core::Result<()> {
                    unsafe {
                        native_float.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                        native_float.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                        native_float.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
                        reader.SetCurrentMediaType(aidx, None, &native_float)?;
                    }
                    Ok(())
                })()
                .map_err(|e| {
                    S2Error::Adapter(format!(
                        "IMFSourceReader SetCurrentMediaType(Float32) on `{}` failed: {e}",
                        opts.path
                    ))
                })?;
            }

            if let Ok(cur_atype) = unsafe { reader.GetCurrentMediaType(aidx) } {
                let (sr, ch) = read_audio_type_params(&cur_atype);
                if let Some(sr) = sr {
                    audio_actual_sr = sr;
                }
                if let Some(ch) = ch {
                    audio_actual_ch = ch;
                }
            }
            Some(aidx)
        } else {
            None
        };

        Ok(Self {
            inner: SendSourceReader { reader },
            label: file_display_label(&opts.path),
            probe,
            video_stream_idx,
            audio_stream_idx,
            video_width,
            video_height,
            video_stride,
            audio_actual_sr,
            audio_actual_ch,
            target_width: opts.target_width,
            color_mode: opts.color_mode,
            loop_media: opts.loop_media,
            video_eos: video_stream_idx.is_none(),
            audio_eos: audio_stream_idx.is_none(),
            loop_epoch: None,
            packets_this_pass: 0,
        })
    }

    fn refresh_stream_format(&mut self, stream_idx: u32) {
        if self.video_stream_idx == Some(stream_idx)
            && let Ok(cur_vtype) = unsafe { self.inner.reader.GetCurrentMediaType(stream_idx) }
        {
            let (w, h, _) = read_video_type_geometry(&cur_vtype);
            if let Some(w) = w {
                self.video_width = w;
            }
            if let Some(h) = h {
                self.video_height = h;
            }
            self.video_stride = read_video_stride(&cur_vtype, self.video_width);
        } else if self.audio_stream_idx == Some(stream_idx)
            && let Ok(cur_atype) = unsafe { self.inner.reader.GetCurrentMediaType(stream_idx) }
        {
            let (sr, ch) = read_audio_type_params(&cur_atype);
            if let Some(sr) = sr {
                self.audio_actual_sr = sr;
            }
            if let Some(ch) = ch {
                self.audio_actual_ch = ch;
            }
        }
    }

    fn pace_for_loop(&mut self, pts_ms: u64) {
        if !self.loop_media {
            return;
        }
        let now = Instant::now();
        match self.loop_epoch {
            None => {
                self.loop_epoch = Some((now, pts_ms));
            }
            Some((start, base_pts)) => {
                let target_elapsed = Duration::from_millis(pts_ms.saturating_sub(base_pts));
                let actual_elapsed = now.saturating_duration_since(start);
                if target_elapsed > actual_elapsed {
                    let wait = target_elapsed
                        .saturating_sub(actual_elapsed)
                        .min(Duration::from_millis(250));
                    if !wait.is_zero() {
                        std::thread::sleep(wait);
                    }
                }
            }
        }
    }

    fn rewind_to_start(&mut self) -> Result<(), S2Error> {
        let zero_pos = PROPVARIANT::from(0_i64);
        // SAFETY: `GUID::zeroed()` (`GUID_NULL`) selects 100-nanosecond time units for `SetCurrentPosition`.
        unsafe {
            self.inner
                .reader
                .SetCurrentPosition(&GUID::zeroed(), &zero_pos)
        }
        .map_err(|e| {
            S2Error::Adapter(format!(
                "IMFSourceReader::SetCurrentPosition(0) for `{}` failed: {e}",
                self.label
            ))
        })?;
        self.video_eos = self.video_stream_idx.is_none();
        self.audio_eos = self.audio_stream_idx.is_none();
        self.loop_epoch = None;
        self.packets_this_pass = 0;
        Ok(())
    }
}

impl MediaFileReaderSession for MfSourceReaderSession {
    fn probe(&self) -> &MediaFileProbe {
        &self.probe
    }

    fn next_packet(&mut self) -> Result<MediaFilePacket, S2Error> {
        ensure_mf_and_com()?;

        if self.video_stream_idx.is_none() && self.audio_stream_idx.is_none() {
            return Ok(MediaFilePacket::EndOfStream);
        }

        loop {
            if self.video_eos && self.audio_eos {
                if self.loop_media && self.packets_this_pass > 0 {
                    self.rewind_to_start()?;
                } else {
                    return Ok(MediaFilePacket::EndOfStream);
                }
            }

            let mut actual_idx = 0u32;
            let mut stream_flags = 0u32;
            let mut timestamp_100ns = 0i64;
            let mut sample: Option<IMFSample> = None;

            // SAFETY: Out-pointers reference stack locals for the duration of `ReadSample`.
            unsafe {
                self.inner.reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut actual_idx),
                    Some(&mut stream_flags),
                    Some(&mut timestamp_100ns),
                    Some(&mut sample),
                )
            }
            .map_err(|e| {
                S2Error::Adapter(format!(
                    "IMFSourceReader::ReadSample(`{}`) failed: {e}",
                    self.label
                ))
            })?;

            if (stream_flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                self.refresh_stream_format(actual_idx);
            }

            let is_eos = (stream_flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0;
            if is_eos {
                if self.video_stream_idx == Some(actual_idx) {
                    self.video_eos = true;
                } else if self.audio_stream_idx == Some(actual_idx) {
                    self.audio_eos = true;
                } else {
                    self.video_eos = true;
                    self.audio_eos = true;
                }
            }

            let Some(sample) = sample else {
                if self.video_eos && self.audio_eos {
                    if self.loop_media && self.packets_this_pass > 0 {
                        self.rewind_to_start()?;
                        continue;
                    }
                    return Ok(MediaFilePacket::EndOfStream);
                }
                continue;
            };

            let pts_ms = (timestamp_100ns.max(0) as u64) / 10_000;
            self.pace_for_loop(pts_ms);

            if self.video_stream_idx == Some(actual_idx) {
                let raw = read_sample_bytes(&sample)?;
                if self.video_width == 0 || self.video_height == 0 || raw.is_empty() {
                    continue;
                }
                let rgb =
                    bgrx_to_rgb24(&raw, self.video_width, self.video_height, self.video_stride);
                let image = apply_video_transforms(
                    &self.label,
                    rgb,
                    self.video_width,
                    self.video_height,
                    self.target_width,
                    self.color_mode,
                );
                self.packets_this_pass += 1;
                return Ok(MediaFilePacket::VideoFrame { image, pts_ms });
            }

            if self.audio_stream_idx == Some(actual_idx) {
                let raw = read_sample_bytes(&sample)?;
                if raw.len() < 4 {
                    continue;
                }
                let mut samples = bytes_to_f32le_samples(&raw);
                if samples.is_empty() {
                    continue;
                }

                // Normalize to 48 kHz stereo float32 if the decoder delivered a different native format.
                if self.audio_actual_ch != TARGET_AUDIO_CH {
                    samples = downmix_channels_f32(
                        &samples,
                        usize::from(self.audio_actual_ch),
                        usize::from(TARGET_AUDIO_CH),
                    );
                }
                if self.audio_actual_sr != TARGET_AUDIO_SR {
                    samples = resample_linear_f32(
                        &samples,
                        usize::from(TARGET_AUDIO_CH),
                        self.audio_actual_sr,
                        TARGET_AUDIO_SR,
                    );
                }

                self.packets_this_pass += 1;
                return Ok(MediaFilePacket::AudioChunk(RawAudioChunk {
                    device_id: self.label.clone(),
                    sample_rate_hz: TARGET_AUDIO_SR,
                    native_channels: TARGET_AUDIO_CH as u8,
                    samples,
                }));
            }
        }
    }
}

// --- Bounded `ffmpeg` Fallback for Non-MF Containers (`.mkv`, `.webm`, `.opus`, ...) ---

fn find_ffprobe_on_path() -> Option<PathBuf> {
    if let Some(ffmpeg) = find_ffmpeg_on_path()
        && let Some(dir) = ffmpeg.parent()
    {
        for candidate in ["ffprobe.exe", "ffprobe"] {
            let full = dir.join(candidate);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for candidate in ["ffprobe.exe", "ffprobe"] {
            let full = dir.join(candidate);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

fn parse_ffprobe_rate(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0/0" {
        return None;
    }
    if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num: f64 = num_s.parse().ok()?;
        let den: f64 = den_s.parse().ok()?;
        if num > 0.0 && den > 0.0 {
            let fps = (num / den) as f32;
            return (fps.is_finite() && fps > 0.0 && fps <= 1000.0).then_some(fps);
        }
        return None;
    }
    let fps: f32 = trimmed.parse().ok()?;
    (fps.is_finite() && fps > 0.0 && fps <= 1000.0).then_some(fps)
}

fn probe_media_file_ffmpeg(normalized_path: &str) -> Result<MediaFileProbe, S2Error> {
    if let Some(ffprobe) = find_ffprobe_on_path() {
        let output = Command::new(&ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,width,height,avg_frame_rate,r_frame_rate,sample_rate,channels",
                "-of",
                "json",
                normalized_path,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| S2Error::Adapter(format!("failed to invoke ffprobe: {e}")))?;

        if output.status.success() {
            let json: serde_json::Value = serde_json::from_slice(&output.stdout)
                .map_err(|e| S2Error::Adapter(format!("failed to parse ffprobe JSON: {e}")))?;
            let streams = json
                .get("streams")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            let mut has_video = false;
            let mut has_audio = false;
            let mut width = None;
            let mut height = None;
            let mut fps = None;
            let mut sample_rate_hz = None;
            let mut channels = None;

            for stream in streams {
                match stream.get("codec_type").and_then(|v| v.as_str()) {
                    Some("video") if !has_video => {
                        has_video = true;
                        width = stream
                            .get("width")
                            .and_then(|v| v.as_u64())
                            .and_then(|v| u32::try_from(v).ok())
                            .filter(|&v| v > 0);
                        height = stream
                            .get("height")
                            .and_then(|v| v.as_u64())
                            .and_then(|v| u32::try_from(v).ok())
                            .filter(|&v| v > 0);
                        fps = stream
                            .get("avg_frame_rate")
                            .and_then(|v| v.as_str())
                            .and_then(parse_ffprobe_rate)
                            .or_else(|| {
                                stream
                                    .get("r_frame_rate")
                                    .and_then(|v| v.as_str())
                                    .and_then(parse_ffprobe_rate)
                            });
                    }
                    Some("audio") if !has_audio => {
                        has_audio = true;
                        sample_rate_hz = stream
                            .get("sample_rate")
                            .and_then(|v| {
                                v.as_str()
                                    .and_then(|s| s.parse::<u32>().ok())
                                    .or_else(|| v.as_u64().and_then(|n| u32::try_from(n).ok()))
                            })
                            .filter(|&v| v > 0);
                        channels = stream
                            .get("channels")
                            .and_then(|v| v.as_u64())
                            .and_then(|v| u16::try_from(v).ok())
                            .filter(|&v| v > 0);
                    }
                    _ => {}
                }
            }

            if has_video || has_audio {
                return Ok(MediaFileProbe {
                    has_video,
                    has_audio,
                    width,
                    height,
                    fps,
                    sample_rate_hz,
                    channels,
                    backend: "ffmpeg/media-reader".into(),
                });
            }
        }
    }

    // Minimal `ffmpeg -i` fallback if `ffprobe` is absent next to `ffmpeg`.
    let ffmpeg =
        find_ffmpeg_on_path().ok_or_else(|| S2Error::Adapter("ffmpeg not found on PATH".into()))?;
    let output = Command::new(&ffmpeg)
        .args(["-hide_banner", "-i", normalized_path])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| S2Error::Adapter(format!("failed to invoke ffmpeg probe: {e}")))?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut has_video = false;
    let mut has_audio = false;
    let mut width = None;
    let mut height = None;
    let mut fps = None;
    let mut sample_rate_hz = None;
    let mut channels = None;

    for line in stderr.lines() {
        let trimmed = line.trim();
        if trimmed.contains("Video:") && !has_video {
            has_video = true;
            for part in trimmed.split(',') {
                let token = part.split_whitespace().next().unwrap_or("");
                if width.is_none()
                    && let Some((w_s, h_s)) = token.split_once('x')
                    && let (Ok(w), Ok(h)) = (w_s.parse::<u32>(), h_s.parse::<u32>())
                    && w > 0
                    && h > 0
                {
                    width = Some(w);
                    height = Some(h);
                }
                if fps.is_none() && part.contains(" fps") {
                    let rate_tok = part.split_whitespace().next().unwrap_or("");
                    fps = parse_ffprobe_rate(rate_tok);
                }
            }
        } else if trimmed.contains("Audio:") && !has_audio {
            has_audio = true;
            for part in trimmed.split(',') {
                let p = part.trim();
                if sample_rate_hz.is_none() && p.ends_with(" Hz") {
                    let hz_tok = p.split_whitespace().next().unwrap_or("");
                    sample_rate_hz = hz_tok.parse::<u32>().ok().filter(|&v| v > 0);
                }
                if channels.is_none() {
                    if p.contains("mono") {
                        channels = Some(1);
                    } else if p.contains("stereo") {
                        channels = Some(2);
                    }
                }
            }
        }
    }

    if !has_video && !has_audio {
        return Err(S2Error::Adapter(format!(
            "ffmpeg found no decodable video or audio streams in `{normalized_path}`"
        )));
    }

    Ok(MediaFileProbe {
        has_video,
        has_audio,
        width,
        height,
        fps,
        sample_rate_hz,
        channels,
        backend: "ffmpeg/media-reader".into(),
    })
}

struct FfmpegMediaFileReader {
    probe: MediaFileProbe,
    rx: Option<Receiver<MediaFilePacket>>,
    children: Vec<Child>,
    threads: Vec<JoinHandle<()>>,
}

impl FfmpegMediaFileReader {
    fn open(opts: MediaFileOpenOptions) -> Result<Self, S2Error> {
        let ffmpeg = find_ffmpeg_on_path()
            .ok_or_else(|| S2Error::Adapter("ffmpeg not found on PATH".into()))?;
        let probe = probe_media_file_ffmpeg(&opts.path)?;
        let label = file_display_label(&opts.path);

        let want_video = opts.want_video && probe.has_video;
        let want_audio = opts.want_audio && probe.has_audio;
        if !want_video && !want_audio {
            return Ok(Self {
                probe,
                rx: None,
                children: Vec::new(),
                threads: Vec::new(),
            });
        }

        let (tx, rx) = mpsc::sync_channel::<MediaFilePacket>(16);
        let mut children = Vec::new();
        let mut threads = Vec::new();

        if want_video
            && let (Some(src_w), Some(src_h)) = (probe.width, probe.height)
            && src_w > 0
            && src_h > 0
        {
            let (out_w, out_h) = if let Some(tw) = opts.target_width
                && tw > 0
                && tw < src_w
            {
                let h = ((u64::from(tw) * u64::from(src_h) + u64::from(src_w) / 2)
                    / u64::from(src_w))
                .max(1) as u32;
                (tw, h)
            } else {
                (src_w, src_h)
            };

            let mut cmd = Command::new(&ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error"]);
            if opts.loop_media {
                cmd.args(["-stream_loop", "-1", "-re"]);
            }
            cmd.args(["-i", &opts.path, "-an"]);
            if out_w != src_w || out_h != src_h {
                cmd.args(["-vf", &format!("scale={out_w}:{out_h}")]);
            }
            cmd.args(["-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"]);

            let mut child = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn ffmpeg video reader: {e}"))
                })?;

            let mut stdout = child.stdout.take().ok_or_else(|| {
                S2Error::Adapter("ffmpeg video reader stdout pipe unavailable".into())
            })?;
            let tx_v = tx.clone();
            let label_v = label.clone();
            let fps_v = f64::from(probe.fps.unwrap_or(30.0).max(1.0));
            let color_mode = opts.color_mode;
            let frame_bytes = (out_w as usize)
                .saturating_mul(out_h as usize)
                .saturating_mul(3);

            let handle = std::thread::Builder::new()
                .name("s2-ffmpeg-video-reader".into())
                .spawn(move || {
                    let mut frame_idx = 0u64;
                    let mut buf = vec![0u8; frame_bytes];
                    loop {
                        let mut filled = 0usize;
                        while filled < frame_bytes {
                            match stdout.read(&mut buf[filled..]) {
                                Ok(0) => return,
                                Ok(n) => filled += n,
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                Err(_) => return,
                            }
                        }
                        let mut rgb = buf.clone();
                        if color_mode == DisplayColorMode::Gray {
                            let gray = rgb_to_gray(&rgb);
                            let mut rgb_gray = Vec::with_capacity(gray.len() * 3);
                            for g in gray {
                                rgb_gray.push(g);
                                rgb_gray.push(g);
                                rgb_gray.push(g);
                            }
                            rgb = rgb_gray;
                        }
                        let pts_ms = ((frame_idx as f64) * 1000.0 / fps_v) as u64;
                        frame_idx += 1;
                        let packet = MediaFilePacket::VideoFrame {
                            image: RawDisplayImage {
                                monitor_id: label_v.clone(),
                                width: out_w,
                                height: out_h,
                                native_width: src_w,
                                native_height: src_h,
                                rgb,
                            },
                            pts_ms,
                        };
                        if tx_v.send(packet).is_err() {
                            return;
                        }
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn ffmpeg video reader thread: {e}"))
                })?;

            children.push(child);
            threads.push(handle);
        }

        if want_audio {
            let mut cmd = Command::new(&ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error"]);
            if opts.loop_media {
                cmd.args(["-stream_loop", "-1", "-re"]);
            }
            cmd.args([
                "-i", &opts.path, "-vn", "-ar", "48000", "-ac", "2", "-f", "f32le", "pipe:1",
            ]);

            let mut child = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn ffmpeg audio reader: {e}"))
                })?;

            let mut stdout = child.stdout.take().ok_or_else(|| {
                S2Error::Adapter("ffmpeg audio reader stdout pipe unavailable".into())
            })?;
            let tx_a = tx.clone();
            let label_a = label;
            let chunk_bytes = FFMPEG_AUDIO_CHUNK_FRAMES * usize::from(TARGET_AUDIO_CH) * 4;

            let handle = std::thread::Builder::new()
                .name("s2-ffmpeg-audio-reader".into())
                .spawn(move || {
                    let mut buf = vec![0u8; chunk_bytes];
                    loop {
                        let mut filled = 0usize;
                        while filled < chunk_bytes {
                            match stdout.read(&mut buf[filled..]) {
                                Ok(0) => break,
                                Ok(n) => filled += n,
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                Err(_) => return,
                            }
                        }
                        let usable = filled - (filled % 8); // stereo float32 frame = 8 bytes
                        if usable > 0 {
                            let samples = bytes_to_f32le_samples(&buf[..usable]);
                            let packet = MediaFilePacket::AudioChunk(RawAudioChunk {
                                device_id: label_a.clone(),
                                sample_rate_hz: TARGET_AUDIO_SR,
                                native_channels: TARGET_AUDIO_CH as u8,
                                samples,
                            });
                            if tx_a.send(packet).is_err() {
                                return;
                            }
                        }
                        if filled < chunk_bytes {
                            return;
                        }
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn ffmpeg audio reader thread: {e}"))
                })?;

            children.push(child);
            threads.push(handle);
        }

        drop(tx);

        Ok(Self {
            probe,
            rx: Some(rx),
            children,
            threads,
        })
    }
}

impl MediaFileReaderSession for FfmpegMediaFileReader {
    fn probe(&self) -> &MediaFileProbe {
        &self.probe
    }

    fn next_packet(&mut self) -> Result<MediaFilePacket, S2Error> {
        let Some(ref rx) = self.rx else {
            return Ok(MediaFilePacket::EndOfStream);
        };
        match rx.recv() {
            Ok(pkt) => Ok(pkt),
            Err(_) => Ok(MediaFilePacket::EndOfStream),
        }
    }
}

impl Drop for FfmpegMediaFileReader {
    fn drop(&mut self) {
        // Drop receiver first so any blocked bounded `sync_channel::send` unblocks immediately.
        self.rx.take();
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

// ============================================================================
// Public Adapter Entry Points
// ============================================================================

/// Opens a Windows Media Foundation H.264 encoder session honoring explicit bitrate and
/// hardware acceleration options (`HardwareAccel::Auto | On | Off`).
pub fn open_h264_encoder_with_options(
    opts: VideoEncodeOptions,
) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
    Ok(Box::new(MfH264Encoder::new_with_options(opts)?))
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

/// Probes a local audio/video file on Windows via `.wav` fast-path, native Windows Media
/// Foundation `IMFSourceReader`, or bounded `ffmpeg`/`ffprobe` fallback.
pub fn probe_media_file(path: &str) -> Result<MediaFileProbe, S2Error> {
    let normalized = normalize_file_path(path);
    if !Path::new(&normalized).is_file() {
        return Err(S2Error::Adapter(format!(
            "media file not found: `{normalized}`"
        )));
    }
    if is_wav_file_candidate(&normalized) {
        return probe_wav_file(&normalized);
    }

    let mf_err =
        match create_mf_source_reader(&normalized).and_then(|r| inspect_mf_source_reader(&r)) {
            Ok((probe, _, _)) => return Ok(probe),
            Err(err) => err,
        };

    if is_ffmpeg_available()
        && let Ok(probe) = probe_media_file_ffmpeg(&normalized)
    {
        return Ok(probe);
    }

    Err(S2Error::CapabilityUnavailable {
        namespace: "system.file.read".into(),
        host: "windows".into(),
        reason: format!(
            "unable to probe media file `{normalized}` with Windows Media Foundation IMFSourceReader ({mf_err}){}",
            if is_ffmpeg_available() {
                " or ffmpeg fallback"
            } else {
                "; install `ffmpeg` on PATH for containers without inbox Windows codecs (e.g. MKV/WebM/Opus)"
            }
        ),
        siblings: vec![
            "system.display.capture".into(),
            "system.audio.playback.spectrum".into(),
        ],
    })
}

/// Opens a streaming local media file reader on Windows via `.wav` fast-path, native Windows
/// Media Foundation `IMFSourceReader`, or bounded `ffmpeg` fallback.
pub fn open_media_file(
    opts: MediaFileOpenOptions,
) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
    let normalized = normalize_file_path(&opts.path);
    if !Path::new(&normalized).is_file() {
        return Err(S2Error::Adapter(format!(
            "media file not found: `{normalized}`"
        )));
    }
    let normalized_opts = MediaFileOpenOptions {
        path: normalized.clone(),
        ..opts
    };

    if is_wav_file_candidate(&normalized) {
        return open_wav_media_reader(normalized_opts);
    }

    let mf_err = match MfSourceReaderSession::open(normalized_opts.clone()) {
        Ok(session) => return Ok(Box::new(session)),
        Err(err) => err,
    };

    if is_ffmpeg_available() {
        match FfmpegMediaFileReader::open(normalized_opts) {
            Ok(session) => return Ok(Box::new(session)),
            Err(ff_err) => {
                return Err(S2Error::CapabilityUnavailable {
                    namespace: "system.file.read".into(),
                    host: "windows".into(),
                    reason: format!(
                        "unable to open media file `{normalized}` via Windows Media Foundation IMFSourceReader ({mf_err}) or ffmpeg fallback ({ff_err})"
                    ),
                    siblings: vec![
                        "system.display.capture".into(),
                        "system.audio.playback.spectrum".into(),
                    ],
                });
            }
        }
    }

    Err(S2Error::CapabilityUnavailable {
        namespace: "system.file.read".into(),
        host: "windows".into(),
        reason: format!(
            "unable to open media file `{normalized}` with Windows Media Foundation IMFSourceReader ({mf_err}); install `ffmpeg` on PATH for containers without inbox Windows codecs (e.g. MKV/WebM/Opus)"
        ),
        siblings: vec![
            "system.display.capture".into(),
            "system.audio.playback.spectrum".into(),
        ],
    })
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
        let _guard = crate::tests::live_audio_lock();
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

        let mut aac =
            MfAacEncoder::new(sample_rate, channels).expect("open real MfAacEncoder(48000, 2)");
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
        assert!(
            contains_fourcc(&init_seg, b"avcC"),
            "init segment missing avcC"
        );
        assert!(
            contains_fourcc(&init_seg, b"esds"),
            "init segment missing esds"
        );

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
        let _guard = crate::tests::live_audio_lock();
        use crate::WindowsAdapter;
        use s2_engine::MediaAdapter;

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
                if h264
                    .encode_rgb(&rgb, 128, 96, 3000, false)
                    .unwrap()
                    .is_some()
                {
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

    #[test]
    fn unit_classify_hw_h264_backend_name() {
        assert_eq!(
            classify_hw_h264_backend_name("AMD H.264 Hardware MFT Encoder"),
            "windows/mf-h264-amf"
        );
        assert_eq!(
            classify_hw_h264_backend_name("AMF Video Encoder H264"),
            "windows/mf-h264-amf"
        );
        assert_eq!(
            classify_hw_h264_backend_name("NVIDIA H.264 Encoder MFT"),
            "windows/mf-h264-nvenc"
        );
        assert_eq!(
            classify_hw_h264_backend_name("NVENC H264 Hardware MFT"),
            "windows/mf-h264-nvenc"
        );
        assert_eq!(
            classify_hw_h264_backend_name("Intel® Quick Sync Video H.264 Encoder MFT"),
            "windows/mf-h264-qsv"
        );
        assert_eq!(
            classify_hw_h264_backend_name("QSV H.264 MFT"),
            "windows/mf-h264-qsv"
        );
        assert_eq!(
            classify_hw_h264_backend_name("Qualcomm Adreno H.264 Encoder MFT"),
            "windows/mf-hw-h264"
        );
        assert_eq!(classify_hw_h264_backend_name(""), "windows/mf-hw-h264");
    }

    #[test]
    fn unit_bgrx_to_rgb24_handles_positive_and_negative_stride() {
        // 2x2 image in BGRX:
        // top row:    (R=10, G=20, B=30), (R=40, G=50, B=60)
        // bottom row: (R=70, G=80, B=90), (R=100, G=110, B=120)
        let top_down = [
            30u8, 20, 10, 255, 60, 50, 40, 255, // row 0
            90, 80, 70, 255, 120, 110, 100, 255, // row 1
        ];
        let rgb_pos = bgrx_to_rgb24(&top_down, 2, 2, 8);
        assert_eq!(
            rgb_pos,
            vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]
        );

        // Bottom-up layout (stride = -8): row 1 stored first in memory, row 0 stored second.
        let bottom_up = [
            90u8, 80, 70, 255, 120, 110, 100, 255, // bottom scanline
            30, 20, 10, 255, 60, 50, 40, 255, // top scanline
        ];
        let rgb_neg = bgrx_to_rgb24(&bottom_up, 2, 2, -8);
        assert_eq!(rgb_neg, rgb_pos);
    }

    #[test]
    fn live_open_h264_encoder_with_options_auto_and_off() {
        let _guard = crate::tests::live_audio_lock();
        use crate::WindowsAdapter;
        use s2_engine::MediaAdapter;

        let adapter = WindowsAdapter::new();
        let hw_probed = probe_windows_hw_h264_mfts();
        let codecs = adapter.media_codecs();
        eprintln!("[MF HW probe] detected hw_mfts={hw_probed:?} | media_codecs={codecs:?}");

        // If any hardware H.264 MFT was detected, it must be advertised ahead of `windows/mf-h264`.
        if let Some(first_hw) = hw_probed.first() {
            let hw_pos = codecs
                .iter()
                .position(|c| c == first_hw)
                .expect("hw codec advertised");
            let sw_pos = codecs
                .iter()
                .position(|c| c == "windows/mf-h264")
                .expect("sw codec advertised");
            assert!(
                hw_pos < sw_pos,
                "expected hardware codec `{first_hw}` ahead of `windows/mf-h264` in {codecs:?}"
            );
        }

        let w = 256u32;
        let h = 144u32;
        let fps = 30u32;
        let frame_dur_90k = 90_000 / fps;
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 3) as usize;
                rgb[idx] = (x & 0xFF) as u8;
                rgb[idx + 1] = (y & 0xFF) as u8;
                rgb[idx + 2] = ((x + y) & 0xFF) as u8;
            }
        }

        for (label, hw) in [("auto", HardwareAccel::Auto), ("off", HardwareAccel::Off)] {
            let mut enc = adapter
                .open_h264_encoder_with_options(VideoEncodeOptions {
                    width: w,
                    height: h,
                    fps,
                    bitrate_kbps: Some(1_500),
                    hw,
                })
                .unwrap_or_else(|e| panic!("open_h264_encoder_with_options({label}) failed: {e}"));

            let name = enc.encoder_name();
            if hw == HardwareAccel::Off {
                assert_eq!(name, "windows/mf-h264");
            }
            let cfg = enc.track_config();
            assert!(
                cfg.sps.len() >= 4,
                "[{label}/{name}] expected SPS >= 4 B, got {}",
                cfg.sps.len()
            );
            assert!(
                !cfg.pps.is_empty(),
                "[{label}/{name}] expected non-empty PPS"
            );

            let mut chunks = Vec::new();
            for i in 0..6u32 {
                if let Some(c) = enc
                    .encode_rgb(&rgb, w, h, frame_dur_90k, i == 0)
                    .unwrap_or_else(|e| panic!("[{label}/{name}] encode_rgb({i}) failed: {e}"))
                {
                    chunks.push(c);
                }
            }
            chunks.extend(
                enc.flush()
                    .unwrap_or_else(|e| panic!("[{label}/{name}] flush failed: {e}")),
            );

            let keyframes = chunks.iter().filter(|c| c.is_keyframe).count();
            let total_bytes: usize = chunks.iter().map(|c| c.avcc.len()).sum();
            assert!(
                keyframes >= 1 && total_bytes > 0,
                "[{label}/{name}] expected >= 1 keyframe and non-empty avcC payload, got chunks={} keyframes={} bytes={}",
                chunks.len(),
                keyframes,
                total_bytes
            );
            eprintln!(
                "[MF H.264 ladder] mode={label} -> winner={name} | SPS={} B | PPS={} B | chunks={} | keyframes={} | bytes={}",
                cfg.sps.len(),
                cfg.pps.len(),
                chunks.len(),
                keyframes,
                total_bytes
            );
        }

        // Also verify `HardwareAccel::On` behavior honestly matches detected hardware MFTs.
        match adapter.open_h264_encoder_with_options(VideoEncodeOptions {
            width: w,
            height: h,
            fps,
            bitrate_kbps: Some(1_500),
            hw: HardwareAccel::On,
        }) {
            Ok(enc) => {
                assert_ne!(
                    enc.encoder_name(),
                    "windows/mf-h264",
                    "hw=on must not silently return software windows/mf-h264"
                );
            }
            Err(S2Error::CapabilityUnavailable { namespace, .. }) => {
                assert_eq!(namespace, "media.codec.h264");
            }
            Err(other) => panic!("unexpected hw=on error: {other:?}"),
        }
    }

    #[test]
    fn live_mf_source_reader_roundtrip_mp4_video_and_audio() {
        let _guard = crate::tests::live_audio_lock();
        use crate::WindowsAdapter;
        use s2_engine::MediaAdapter;

        struct TempFileGuard(PathBuf);
        impl Drop for TempFileGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }

        let w = 256u32;
        let h = 144u32;
        let fps = 30u32;
        let sample_rate = 48_000u32;
        let channels = 2u16;

        // 1. Encode a tiny synthetic A+V fragmented MP4 using native Windows MF encoders + Fmp4Muxer.
        let mut h264 = MfH264Encoder::new(w, h, fps).expect("open software H.264 encoder");
        let mut aac = MfAacEncoder::new(sample_rate, channels).expect("open AAC encoder");
        let vcfg = h264.track_config();
        let acfg = aac.track_config();

        let frame_dur_90k = 90_000 / fps;
        let mut video_chunks = Vec::new();
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for frame_idx in 0..12u32 {
            for y in 0..h {
                for x in 0..w {
                    let idx = ((y * w + x) * 3) as usize;
                    rgb[idx] = ((x * 2 + frame_idx * 13) & 0xFF) as u8;
                    rgb[idx + 1] = ((y * 2 + frame_idx * 7) & 0xFF) as u8;
                    rgb[idx + 2] = ((frame_idx * 19) & 0xFF) as u8;
                }
            }
            if let Some(chunk) = h264
                .encode_rgb(&rgb, w, h, frame_dur_90k, frame_idx == 0)
                .expect("encode_rgb")
            {
                video_chunks.push(chunk);
            }
        }
        video_chunks.extend(h264.flush().expect("flush H.264"));
        assert!(!video_chunks.is_empty());

        let mut audio_chunks = Vec::new();
        let mut phase = 0.0_f64;
        let step = 2.0 * std::f64::consts::PI * 440.0 / f64::from(sample_rate);
        for _ in 0..12 {
            let mut pcm = Vec::with_capacity(AAC_FRAME_SAMPLES * usize::from(channels));
            for _ in 0..AAC_FRAME_SAMPLES {
                let s = (phase.sin() * 0.35) as f32;
                pcm.push(s);
                pcm.push(s);
                phase += step;
            }
            audio_chunks.extend(aac.encode_pcm(&pcm, 1.0).expect("encode_pcm"));
        }
        assert!(!audio_chunks.is_empty());

        let mut muxer = Fmp4Muxer::new(Some(vcfg), Some(acfg)).expect("Fmp4Muxer::new");
        let init_seg = muxer.init_segment();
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
        let frag = muxer
            .mux_av_fragment(&video_samples, &audio_samples)
            .expect("mux_av_fragment");

        let mut mp4_bytes = Vec::with_capacity(init_seg.len() + frag.len());
        mp4_bytes.extend_from_slice(&init_seg);
        mp4_bytes.extend_from_slice(&frag);

        let temp_path = std::env::temp_dir().join(format!(
            "s2_mf_roundtrip_{}_{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::write(&temp_path, &mp4_bytes).expect("write temp mp4");
        let _cleanup = TempFileGuard(temp_path.clone());
        let path_str = temp_path.to_string_lossy().to_string();

        // 2. Probe via WindowsAdapter::probe_media_file (`IMFSourceReader`).
        let adapter = WindowsAdapter::new();
        let probe = adapter
            .probe_media_file(&path_str)
            .expect("probe_media_file temp mp4");
        assert_eq!(probe.backend, "windows/mf-source-reader");
        assert!(probe.has_video, "expected has_video == true: {probe:?}");
        assert!(probe.has_audio, "expected has_audio == true: {probe:?}");
        assert_eq!(probe.width, Some(w));
        assert_eq!(probe.height, Some(h));
        assert_eq!(probe.sample_rate_hz, Some(sample_rate));
        assert_eq!(probe.channels, Some(channels));

        // 3. Open and read back both VideoFrame and AudioChunk packets via `IMFSourceReader`.
        let mut reader = adapter
            .open_media_file(MediaFileOpenOptions {
                path: path_str,
                want_video: true,
                want_audio: true,
                target_width: Some(128),
                color_mode: DisplayColorMode::Gray,
                loop_media: false,
            })
            .expect("open_media_file temp mp4");

        let mut video_frames = 0usize;
        let mut audio_packets = 0usize;
        let mut total_audio_samples = 0usize;

        for _ in 0..256 {
            match reader.next_packet().expect("next_packet") {
                MediaFilePacket::VideoFrame { image, .. } => {
                    assert_eq!(image.width, 128);
                    assert_eq!(image.height, 72);
                    assert_eq!(image.rgb.len(), (128 * 72 * 3) as usize);
                    // Verify grayscale conversion (R == G == B for every pixel).
                    assert!(
                        image
                            .rgb
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .all(|px| px[0] == px[1] && px[1] == px[2]),
                        "expected grayscale RGB24 pixels"
                    );
                    video_frames += 1;
                }
                MediaFilePacket::AudioChunk(chunk) => {
                    assert_eq!(chunk.sample_rate_hz, 48_000);
                    assert_eq!(chunk.native_channels, 2);
                    assert!(!chunk.samples.is_empty());
                    total_audio_samples += chunk.samples.len();
                    audio_packets += 1;
                }
                MediaFilePacket::EndOfStream => break,
            }
        }

        assert!(
            video_frames >= 1,
            "expected >= 1 decoded VideoFrame from IMFSourceReader, got {video_frames}"
        );
        assert!(
            audio_packets >= 1 && total_audio_samples > 0,
            "expected >= 1 decoded AudioChunk from IMFSourceReader, got packets={audio_packets}, samples={total_audio_samples}"
        );
        eprintln!(
            "[MF SourceReader roundtrip] probe={probe:?} | video_frames={video_frames} | audio_packets={audio_packets} ({total_audio_samples} f32 samples)"
        );
    }
}
