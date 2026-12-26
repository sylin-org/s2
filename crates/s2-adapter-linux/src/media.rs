//! Linux media codec capability ladder, hardware-first H.264 encoder ladder (`h264_nvenc` ->
//! `h264_vaapi` -> `h264_qsv` -> `libx264`), image file decoder (`ppm`/`png` in-process, `ffmpeg`,
//! ImageMagick `convert`), streaming `ffmpeg` subprocess encoders (H.264, AAC-LC, MP3), and local
//! media file probing/demuxing (pure-Rust `.wav` fast-path + `ffprobe`/`ffmpeg`).

use crate::desktop::parse_ppm_p6;
use crate::command::{command_in_path, run_cmd_capture_bounded};
use s2_engine::fmp4::{
    AacTrackConfig, H264TrackConfig, aac_lc_audio_specific_config, align_even_dims,
    annex_b_to_avcc, extract_sps_pps, f32_pcm_to_i16le_bytes, split_annex_b_nals,
};
use s2_engine::pipeline::{decode_ppm_p6_file, normalize_file_path};
use s2_engine::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, HardwareAccel, MediaFileOpenOptions,
    MediaFilePacket, MediaFileProbe, MediaFileReaderSession, RawAudioChunk, RawDisplayImage,
    S2Error, VideoEncodeOptions, VideoEncoderSession, open_wav_media_reader, probe_wav_file,
};
use s2_spec::DisplayColorMode;
use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const IMAGE_DECODE_TIMEOUT: Duration = Duration::from_secs(10);
const MEDIA_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const FFMPEG_ENCODER_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Upper bound for decoded PPM P6 stdout (128 MiB handles up to 8K RGB24 frames cleanly).
const MAX_DECODED_IMAGE_BYTES: usize = 128 * 1024 * 1024;
const MAX_MEDIA_PROBE_BYTES: usize = 256 * 1024;
const MAX_ENCODER_PROBE_BYTES: usize = 512 * 1024;
const PIPE_READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_STDERR_CAPTURE_BYTES: usize = 64 * 1024;
const H264_FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const H264_NEXT_FRAME_TIMEOUT: Duration = Duration::from_millis(500);
const H264_COALESCE_WINDOW: Duration = Duration::from_millis(2);
const H264_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
const AUDIO_DRAIN_WAIT: Duration = Duration::from_millis(5);
const AAC_FRAME_SAMPLES: u32 = 1024;
const MP3_FRAME_SAMPLES: u32 = 1152;
const MEDIA_READER_AUDIO_SAMPLE_RATE: u32 = 48_000;
const MEDIA_READER_AUDIO_CHANNELS: u8 = 2;
/// 20 ms of 48 kHz stereo f32le PCM (`960 * 2 * 4 = 7680` bytes).
const MEDIA_READER_AUDIO_CHUNK_BYTES: usize = 960 * 2 * 4;
const MEDIA_READER_AUDIO_CHUNK_DURATION: Duration = Duration::from_millis(20);
const MEDIA_READER_CHANNEL_CAPACITY: usize = 32;

// ============================================================================
// CACHED CODEC PROBE & ADVERTISED CODEC LADDER
// ============================================================================

/// Cached `PATH` & hardware device availability of Linux media tools and GPU H.264 encoders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinuxMediaProbe {
    pub has_ffmpeg: bool,
    pub has_ffprobe: bool,
    pub has_convert: bool,
    pub has_h264_nvenc: bool,
    pub has_h264_vaapi: bool,
    pub has_h264_qsv: bool,
}

/// Parses `ffmpeg -hide_banner -encoders` stdout and returns `(has_nvenc, has_vaapi, has_qsv)`.
pub fn parse_ffmpeg_h264_encoders(stdout: &str) -> (bool, bool, bool) {
    let mut nvenc = false;
    let mut vaapi = false;
    let mut qsv = false;

    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(flags) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        // Skip legend lines like `V..... = Video` and non-video rows.
        if !flags.starts_with('V') || name == "=" {
            continue;
        }
        match name {
            "h264_nvenc" => nvenc = true,
            "h264_vaapi" => vaapi = true,
            "h264_qsv" => qsv = true,
            _ => {}
        }
    }

    (nvenc, vaapi, qsv)
}

/// Performs a one-time `PATH` and GPU device lookup for Linux media tools and H.264 HW encoders.
pub fn probe_linux_media() -> LinuxMediaProbe {
    let has_ffmpeg = command_in_path("ffmpeg");
    let has_ffprobe = command_in_path("ffprobe");
    let has_convert = command_in_path("convert");

    let (has_h264_nvenc, has_h264_vaapi, has_h264_qsv) = if has_ffmpeg {
        let (enc_nvenc, enc_vaapi, enc_qsv) = match run_cmd_capture_bounded(
            "ffmpeg",
            &["-hide_banner", "-encoders"],
            FFMPEG_ENCODER_PROBE_TIMEOUT,
            MAX_ENCODER_PROBE_BYTES,
        ) {
            Ok(out) if out.success => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                parse_ffmpeg_h264_encoders(&stdout)
            }
            _ => (false, false, false),
        };

        let has_nvidia_dev =
            Path::new("/dev/nvidia0").exists() || Path::new("/dev/nvidiactl").exists();
        let has_dri_render = Path::new("/dev/dri/renderD128").exists();

        (
            enc_nvenc && has_nvidia_dev,
            enc_vaapi && has_dri_render,
            enc_qsv && has_dri_render,
        )
    } else {
        (false, false, false)
    };

    LinuxMediaProbe {
        has_ffmpeg,
        has_ffprobe,
        has_convert,
        has_h264_nvenc,
        has_h264_vaapi,
        has_h264_qsv,
    }
}

/// Builds the ordered list of advertised Linux audio/video codecs and muxers from probe state.
///
/// Advertises detected hardware H.264 encoders ahead of software `linux/ffmpeg-h264`, and always
/// appends the guaranteed zero-dependency pure-Rust decoders/muxers (`rust/png-decode`,
/// `rust/fmp4-muxer`, `rust/wav`).
pub fn build_linux_media_codecs(probe: LinuxMediaProbe) -> Vec<String> {
    let mut codecs = Vec::with_capacity(11);
    if probe.has_ffmpeg {
        if probe.has_h264_nvenc {
            codecs.push("linux/ffmpeg-h264-nvenc".to_owned());
        }
        if probe.has_h264_vaapi {
            codecs.push("linux/ffmpeg-h264-vaapi".to_owned());
        }
        if probe.has_h264_qsv {
            codecs.push("linux/ffmpeg-h264-qsv".to_owned());
        }
        codecs.push("linux/ffmpeg-h264".to_owned());
        codecs.push("linux/ffmpeg-aac".to_owned());
        codecs.push("linux/ffmpeg-mp3".to_owned());
        codecs.push("linux/ffmpeg-decode".to_owned());
    }
    if probe.has_convert {
        codecs.push("linux/imagemagick-decode".to_owned());
    }
    codecs.push("rust/png-decode".to_owned());
    codecs.push("rust/fmp4-muxer".to_owned());
    codecs.push("rust/wav".to_owned());
    codecs
}

/// Returns the cached list of audio/video media codecs available on this Linux host.
pub fn media_codecs(cache: &OnceLock<LinuxMediaProbe>) -> Vec<String> {
    let probe = *cache.get_or_init(probe_linux_media);
    build_linux_media_codecs(probe)
}

// ============================================================================
// HARDWARE-FIRST H.264 BACKEND LADDER & PURE COMMAND ARGUMENT BUILDERS
// ============================================================================

/// Ordered Linux `ffmpeg` H.264 encoder backend candidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxH264Backend {
    Nvenc,
    Vaapi,
    Qsv,
    Libx264,
}

impl LinuxH264Backend {
    /// Canonical S² encoder identifier reported via [`VideoEncoderSession::encoder_name`].
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Nvenc => "linux/ffmpeg-h264-nvenc",
            Self::Vaapi => "linux/ffmpeg-h264-vaapi",
            Self::Qsv => "linux/ffmpeg-h264-qsv",
            Self::Libx264 => "linux/ffmpeg-h264",
        }
    }
}

/// Selects the ordered H.264 encoder fallback ladder for `probe` and `hw` preference.
///
/// - `HardwareAccel::Auto` -> `[Nvenc?, Vaapi?, Qsv?, Libx264]`
/// - `HardwareAccel::On` -> `[Nvenc?, Vaapi?, Qsv?]` (empty if no hardware encoder was detected)
/// - `HardwareAccel::Off` -> `[Libx264]`
pub fn select_linux_h264_candidates(
    probe: &LinuxMediaProbe,
    hw: HardwareAccel,
) -> Vec<LinuxH264Backend> {
    if !probe.has_ffmpeg {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(4);
    match hw {
        HardwareAccel::Auto => {
            if probe.has_h264_nvenc {
                out.push(LinuxH264Backend::Nvenc);
            }
            if probe.has_h264_vaapi {
                out.push(LinuxH264Backend::Vaapi);
            }
            if probe.has_h264_qsv {
                out.push(LinuxH264Backend::Qsv);
            }
            out.push(LinuxH264Backend::Libx264);
        }
        HardwareAccel::On => {
            if probe.has_h264_nvenc {
                out.push(LinuxH264Backend::Nvenc);
            }
            if probe.has_h264_vaapi {
                out.push(LinuxH264Backend::Vaapi);
            }
            if probe.has_h264_qsv {
                out.push(LinuxH264Backend::Qsv);
            }
        }
        HardwareAccel::Off => {
            out.push(LinuxH264Backend::Libx264);
        }
    }
    out
}

/// Builds `ffmpeg` CLI arguments to decode a single image file on disk to binary PPM (`P6`) stdout.
pub fn build_ffmpeg_decode_image_args(path: &str) -> Vec<String> {
    vec![
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-i".to_owned(),
        path.to_owned(),
        "-frames:v".to_owned(),
        "1".to_owned(),
        "-f".to_owned(),
        "image2pipe".to_owned(),
        "-vcodec".to_owned(),
        "ppm".to_owned(),
        "pipe:1".to_owned(),
    ]
}

/// Builds ImageMagick `convert` CLI arguments to decode an image file on disk to binary PPM (`P6`) stdout.
pub fn build_convert_decode_image_args(path: &str) -> Vec<String> {
    vec![path.to_owned(), "ppm:-".to_owned()]
}

/// Selects the preferred DRM render node for VAAPI encoding, preferring non-NVIDIA
/// (Intel `0x8086` / AMD `0x1002`) render nodes on dual-GPU hosts where `/dev/dri/renderD128`
/// belongs to an NVIDIA discrete card that exposes NVENC instead of VAAPI.
pub fn select_vaapi_render_device_from_entries(entries: &[(&str, &str)]) -> String {
    let mut fallback: Option<&str> = None;
    for &(node, vendor) in entries {
        if fallback.is_none() {
            fallback = Some(node);
        }
        let v = vendor.trim().to_ascii_lowercase();
        if v != "0x10de" && !v.is_empty() {
            return format!("/dev/dri/{node}");
        }
    }
    match fallback {
        Some(node) => format!("/dev/dri/{node}"),
        None => "/dev/dri/renderD128".to_owned(),
    }
}

fn resolve_vaapi_render_device() -> String {
    let Ok(rd) = fs::read_dir("/sys/class/drm") else {
        return "/dev/dri/renderD128".to_owned();
    };
    let mut pairs: Vec<(String, String)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("renderD") {
            continue;
        }
        let vendor = fs::read_to_string(entry.path().join("device").join("vendor"))
            .unwrap_or_default()
            .trim()
            .to_owned();
        pairs.push((name, vendor));
    }
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    select_vaapi_render_device_from_entries(&refs)
}

/// Builds `ffmpeg` CLI arguments for low-latency streaming RGB24 -> Annex-B H.264 encoding
/// for a specific [`LinuxH264Backend`] and [`VideoEncodeOptions`].
pub fn build_ffmpeg_h264_args_for_backend(
    backend: LinuxH264Backend,
    opts: VideoEncodeOptions,
) -> Vec<String> {
    let (w, h) = align_even_dims(opts.width.max(2), opts.height.max(2));
    let gop = opts.fps.max(1);
    // Keep rawvideo demuxer rate >= 15 so ffmpeg never stalls stream-probing low-FPS VFR inputs;
    // actual per-sample VFR durations are stamped by `Fmp4Muxer`.
    let pipe_fps = gop.max(15);

    let mut args = vec![
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-fflags".to_owned(),
        "+nobuffer".to_owned(),
        "-flags".to_owned(),
        "low_delay".to_owned(),
    ];

    if backend == LinuxH264Backend::Vaapi {
        args.push("-vaapi_device".to_owned());
        args.push(resolve_vaapi_render_device());
    }

    args.extend([
        "-f".to_owned(),
        "rawvideo".to_owned(),
        "-pix_fmt".to_owned(),
        "rgb24".to_owned(),
        "-s".to_owned(),
        format!("{w}x{h}"),
        "-r".to_owned(),
        pipe_fps.to_string(),
        "-i".to_owned(),
        "pipe:0".to_owned(),
    ]);

    match backend {
        LinuxH264Backend::Nvenc => {
            args.extend([
                "-c:v".to_owned(),
                "h264_nvenc".to_owned(),
                "-preset".to_owned(),
                "p1".to_owned(),
                "-tune".to_owned(),
                "ull".to_owned(),
                "-rc".to_owned(),
                "cbr".to_owned(),
                "-zerolatency".to_owned(),
                "1".to_owned(),
                "-delay".to_owned(),
                "0".to_owned(),
                "-pix_fmt".to_owned(),
                "yuv420p".to_owned(),
                "-g".to_owned(),
                gop.to_string(),
                "-bf".to_owned(),
                "0".to_owned(),
            ]);
        }
        LinuxH264Backend::Vaapi => {
            args.extend([
                "-vf".to_owned(),
                "format=nv12,hwupload".to_owned(),
                "-c:v".to_owned(),
                "h264_vaapi".to_owned(),
                "-g".to_owned(),
                gop.to_string(),
                "-bf".to_owned(),
                "0".to_owned(),
            ]);
        }
        LinuxH264Backend::Qsv => {
            args.extend([
                "-c:v".to_owned(),
                "h264_qsv".to_owned(),
                "-preset".to_owned(),
                "veryfast".to_owned(),
                "-g".to_owned(),
                gop.to_string(),
                "-bf".to_owned(),
                "0".to_owned(),
            ]);
        }
        LinuxH264Backend::Libx264 => {
            args.extend([
                "-c:v".to_owned(),
                "libx264".to_owned(),
                "-preset".to_owned(),
                "ultrafast".to_owned(),
                "-tune".to_owned(),
                "zerolatency".to_owned(),
                "-profile:v".to_owned(),
                "main".to_owned(),
                "-pix_fmt".to_owned(),
                "yuv420p".to_owned(),
                "-g".to_owned(),
                gop.to_string(),
                "-bf".to_owned(),
                "0".to_owned(),
            ]);
        }
    }

    if let Some(kbps) = opts.bitrate_kbps.filter(|&k| k > 0) {
        let buf_kbps = kbps.saturating_mul(2);
        args.extend([
            "-b:v".to_owned(),
            format!("{kbps}k"),
            "-maxrate".to_owned(),
            format!("{kbps}k"),
            "-bufsize".to_owned(),
            format!("{buf_kbps}k"),
        ]);
    }

    args.extend([
        "-flush_packets".to_owned(),
        "1".to_owned(),
        "-f".to_owned(),
        "h264".to_owned(),
        "pipe:1".to_owned(),
    ]);

    args
}

/// Builds `ffmpeg` CLI arguments for low-latency streaming RGB24 -> Annex-B H.264 (`libx264`) encoding.
pub fn build_ffmpeg_h264_args(width: u32, height: u32, fps: u32) -> Vec<String> {
    build_ffmpeg_h264_args_for_backend(
        LinuxH264Backend::Libx264,
        VideoEncodeOptions {
            width,
            height,
            fps,
            bitrate_kbps: None,
            hw: HardwareAccel::Off,
        },
    )
}

/// Builds `ffmpeg` CLI arguments for streaming PCM16LE -> ADTS-framed AAC-LC encoding.
pub fn build_ffmpeg_aac_args(sample_rate: u32, channels: u16) -> Vec<String> {
    let sr = sample_rate.max(8_000);
    let ch = channels.max(1);
    vec![
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-fflags".to_owned(),
        "+nobuffer".to_owned(),
        "-flags".to_owned(),
        "low_delay".to_owned(),
        "-f".to_owned(),
        "s16le".to_owned(),
        "-ar".to_owned(),
        sr.to_string(),
        "-ac".to_owned(),
        ch.to_string(),
        "-i".to_owned(),
        "pipe:0".to_owned(),
        "-c:a".to_owned(),
        "aac".to_owned(),
        "-b:a".to_owned(),
        "128k".to_owned(),
        "-f".to_owned(),
        "adts".to_owned(),
        "pipe:1".to_owned(),
    ]
}

/// Builds `ffmpeg` CLI arguments for streaming PCM16LE -> MP3 (`libmp3lame`) encoding.
pub fn build_ffmpeg_mp3_args(sample_rate: u32, channels: u16) -> Vec<String> {
    let sr = sample_rate.max(8_000);
    let ch = channels.max(1);
    vec![
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-fflags".to_owned(),
        "+nobuffer".to_owned(),
        "-flags".to_owned(),
        "low_delay".to_owned(),
        "-f".to_owned(),
        "s16le".to_owned(),
        "-ar".to_owned(),
        sr.to_string(),
        "-ac".to_owned(),
        ch.to_string(),
        "-i".to_owned(),
        "pipe:0".to_owned(),
        "-c:a".to_owned(),
        "libmp3lame".to_owned(),
        "-b:a".to_owned(),
        "192k".to_owned(),
        "-f".to_owned(),
        "mp3".to_owned(),
        "pipe:1".to_owned(),
    ]
}

// ============================================================================
// PURE BITSTREAM & IMAGE HELPERS (ADTS STRIPPER / H.264 AU / RGB ALIGNMENT)
// ============================================================================

/// Extracts all complete ADTS-framed AAC access units from `buf`, stripping each frame's
/// 7-byte (no CRC) or 9-byte (CRC present) ADTS header and returning raw AAC payloads.
///
/// Any incomplete trailing frame (or lone trailing `0xFF` sync byte) is preserved in `buf`
/// for the next chunk arrival.
pub fn strip_adts_frames(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut pos = 0usize;

    while pos < buf.len() {
        // Scan forward for 12-bit ADTS syncword `0xFFF`.
        if buf[pos] != 0xFF {
            pos += 1;
            continue;
        }
        if pos + 1 >= buf.len() {
            // Retain trailing `0xFF` in case the next chunk begins with `0xF*`.
            break;
        }
        if (buf[pos + 1] & 0xF0) != 0xF0 {
            pos += 1;
            continue;
        }

        // Need at least 7 bytes to parse the ADTS fixed + variable header.
        if buf.len() - pos < 7 {
            break;
        }

        // `protection_absent == 1` => 7-byte header; `0` => 9-byte header (2-byte CRC).
        let header_len: usize = if (buf[pos + 1] & 0x01) == 1 { 7 } else { 9 };

        // 13-bit `aac_frame_length` spans bytes 3 (bits 1..0), 4 (bits 7..0), 5 (bits 7..5).
        let frame_len: usize = (((buf[pos + 3] as usize) & 0x03) << 11)
            | ((buf[pos + 4] as usize) << 3)
            | (((buf[pos + 5] as usize) >> 5) & 0x07);

        // Reject false syncwords whose declared frame length cannot hold a header + payload.
        if frame_len <= header_len {
            pos += 1;
            continue;
        }

        // Wait for remaining bytes if this ADTS frame is truncated at the tail of `buf`.
        if buf.len() - pos < frame_len {
            break;
        }

        frames.push(buf[pos + header_len..pos + frame_len].to_vec());
        pos += frame_len;
    }

    if pos > 0 {
        buf.drain(..pos);
    }

    frames
}

/// Returns `true` if `annex_b` contains at least one H.264 VCL slice NAL unit (types `1..=5`).
pub fn has_h264_vcl_nal(annex_b: &[u8]) -> bool {
    split_annex_b_nals(annex_b)
        .into_iter()
        .any(|nal| matches!(nal.nal_type, 1..=5))
}

/// Updates cached `(sps, pps)` from `annex_b` if present and converts the access unit into AVCC.
pub fn extract_h264_chunk(
    annex_b: &[u8],
    sps_out: &mut Vec<u8>,
    pps_out: &mut Vec<u8>,
    duration_90k: u32,
) -> Option<EncodedVideoChunk> {
    let (sps, pps) = extract_sps_pps(annex_b);
    if let Some(s) = sps {
        *sps_out = s;
    }
    if let Some(p) = pps {
        *pps_out = p;
    }
    let (avcc, is_keyframe) = annex_b_to_avcc(annex_b);
    if avcc.is_empty() {
        return None;
    }
    Some(EncodedVideoChunk {
        avcc,
        is_keyframe,
        duration_90k,
    })
}

/// Adapts an RGB24 frame (`src_w` x `src_h`) to exact even encoder dimensions (`dst_w` x `dst_h`),
/// borrowing zero-copy when dimensions already match or edge-padding otherwise.
fn fit_rgb24_to_dims(
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Cow<'_, [u8]>, S2Error> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err(S2Error::Adapter(format!(
            "invalid RGB24 frame dimensions {src_w}x{src_h} -> {dst_w}x{dst_h}"
        )));
    }
    let expected_src = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| S2Error::Adapter(format!("RGB24 frame size overflow for {src_w}x{src_h}")))?;
    if rgb.len() < expected_src {
        return Err(S2Error::Adapter(format!(
            "truncated RGB24 frame: expected {expected_src} bytes for {src_w}x{src_h}, got {}",
            rgb.len()
        )));
    }

    if src_w == dst_w && src_h == dst_h {
        return Ok(Cow::Borrowed(&rgb[..expected_src]));
    }

    let expected_dst = (dst_w as usize)
        .checked_mul(dst_h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| S2Error::Adapter(format!("RGB24 target overflow for {dst_w}x{dst_h}")))?;
    let mut padded = vec![0u8; expected_dst];
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    for y in 0..dh {
        let sy = y.min(sh - 1);
        for x in 0..dw {
            let sx = x.min(sw - 1);
            let src_idx = (sy * sw + sx) * 3;
            let dst_idx = (y * dw + x) * 3;
            padded[dst_idx..dst_idx + 3].copy_from_slice(&rgb[src_idx..src_idx + 3]);
        }
    }
    Ok(Cow::Owned(padded))
}

// ============================================================================
// LINUX IMAGE FILE DECODER (IN-PROCESS PPM P6 / PNG -> FFMPEG -> IMAGEMAGICK CONVERT)
// ============================================================================

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn image_label_from_path(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_owned()
}

fn file_starts_with_ppm_p6(path: &str) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic).is_ok() && magic == *b"P6"
}

fn try_decode_png_in_process(path: &str) -> Option<Result<RawDisplayImage, String>> {
    let mut file = File::open(path).ok()?;
    let mut magic = [0u8; 8];
    if file.read_exact(&mut magic).is_err() || magic != PNG_MAGIC {
        return None;
    }

    let max_rest = MAX_DECODED_IMAGE_BYTES.saturating_sub(magic.len());
    let mut bytes = Vec::new();
    if let Ok(meta) = file.metadata() {
        let hint = (meta.len() as usize).min(MAX_DECODED_IMAGE_BYTES);
        bytes.reserve(hint);
    }
    bytes.extend_from_slice(&magic);

    let mut limited = file.take((max_rest as u64).saturating_add(1));
    if let Err(err) = limited.read_to_end(&mut bytes) {
        return Some(Err(format!("failed to read PNG file `{path}`: {err}")));
    }
    if bytes.len() > MAX_DECODED_IMAGE_BYTES {
        return Some(Err(format!(
            "PNG file `{path}` exceeds {MAX_DECODED_IMAGE_BYTES}-byte in-process read limit"
        )));
    }

    Some(
        s2_engine::display::decode_png_rgb24(&bytes).map(|(width, height, rgb)| RawDisplayImage {
            monitor_id: image_label_from_path(path),
            width,
            height,
            native_width: width,
            native_height: height,
            rgb,
        }),
    )
}

fn decode_image_via_ffmpeg(path: &str) -> Result<RawDisplayImage, String> {
    let owned_args = build_ffmpeg_decode_image_args(path);
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = run_cmd_capture_bounded(
        "ffmpeg",
        &arg_refs,
        IMAGE_DECODE_TIMEOUT,
        MAX_DECODED_IMAGE_BYTES,
    )?;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("`ffmpeg` image decode failed: {}", stderr.trim()));
    }
    let (width, height, rgb) = parse_ppm_p6(&out.stdout)?;
    Ok(RawDisplayImage {
        monitor_id: image_label_from_path(path),
        width,
        height,
        native_width: width,
        native_height: height,
        rgb,
    })
}

fn decode_image_via_convert(path: &str) -> Result<RawDisplayImage, String> {
    let owned_args = build_convert_decode_image_args(path);
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = run_cmd_capture_bounded(
        "convert",
        &arg_refs,
        IMAGE_DECODE_TIMEOUT,
        MAX_DECODED_IMAGE_BYTES,
    )?;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "`convert` (ImageMagick) image decode failed: {}",
            stderr.trim()
        ));
    }
    let (width, height, rgb) = parse_ppm_p6(&out.stdout)?;
    Ok(RawDisplayImage {
        monitor_id: image_label_from_path(path),
        width,
        height,
        native_width: width,
        native_height: height,
        rgb,
    })
}

/// Decodes a local image file on disk using an explicit [`LinuxMediaProbe`] (deterministic for tests).
///
/// - `.ppm` files (or any file whose magic starts with `P6`) are decoded in-process with zero subprocesses.
/// - Standard 8-bit non-interlaced `.png` files (magic `\x89PNG\r\n\x1a\n`) are decoded in-process with
///   zero subprocesses; unsupported PNG variants (e.g. 16-bit or Adam7 interlaced) fall through cleanly.
/// - Other image formats (`.jpg`, `.bmp`, `.webp`, etc.) decode via `ffmpeg` or `convert`.
/// - Returns [`S2Error::CapabilityUnavailable`] with install hints when neither tool is available.
pub fn decode_image_file_with_probe(
    probe: LinuxMediaProbe,
    host: &str,
    path: &str,
) -> Result<RawDisplayImage, S2Error> {
    let normalized = normalize_file_path(path);

    if normalized.to_ascii_lowercase().ends_with(".ppm") || file_starts_with_ppm_p6(&normalized) {
        return decode_ppm_p6_file(&normalized);
    }

    let mut in_process_png_err: Option<String> = None;
    if let Some(png_res) = try_decode_png_in_process(&normalized) {
        match png_res {
            Ok(img) => return Ok(img),
            Err(err) => in_process_png_err = Some(err),
        }
    }

    if !probe.has_ffmpeg && !probe.has_convert {
        let reason = if let Some(png_err) = in_process_png_err {
            format!(
                "in-process PNG decode could not handle `{normalized}` ({png_err}), and fallback decoding requires `ffmpeg` or `imagemagick` (`convert`) in PATH (install e.g. `sudo apt install ffmpeg` or `sudo apt install imagemagick`); `.png` and `.ppm` (P6) files are decoded in-process"
            )
        } else {
            format!(
                "decoding image file `{normalized}` requires `ffmpeg` or `imagemagick` (`convert`) in PATH (install e.g. `sudo apt install ffmpeg` or `sudo apt install imagemagick`); `.png` and `.ppm` (P6) files are decoded in-process"
            )
        };
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: host.to_owned(),
            reason,
            siblings: vec!["system.display.capture".into()],
        });
    }

    if let Err(err) = fs::metadata(&normalized) {
        return Err(S2Error::Adapter(format!(
            "failed to read image file `{normalized}`: {err}"
        )));
    }

    if probe.has_ffmpeg {
        match decode_image_via_ffmpeg(&normalized) {
            Ok(img) => return Ok(img),
            Err(ff_err) if probe.has_convert => {
                return decode_image_via_convert(&normalized).map_err(|conv_err| {
                    S2Error::Adapter(format!("{ff_err}; fallback {conv_err}"))
                });
            }
            Err(ff_err) => return Err(S2Error::Adapter(ff_err)),
        }
    }

    decode_image_via_convert(&normalized).map_err(S2Error::Adapter)
}

/// Decodes a local image file on disk using the cached Linux media probe.
pub fn decode_image_file(
    cache: &OnceLock<LinuxMediaProbe>,
    host: &str,
    path: &str,
) -> Result<RawDisplayImage, S2Error> {
    let probe = *cache.get_or_init(probe_linux_media);
    decode_image_file_with_probe(probe, host, path)
}

// ============================================================================
// DEADLOCK-FREE STREAMING FFMPEG PIPE HARNESS
// ============================================================================

struct FfmpegPipeProcess {
    program_label: &'static str,
    child: Child,
    stdin: Option<ChildStdin>,
    rx: mpsc::Receiver<Vec<u8>>,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
}

impl FfmpegPipeProcess {
    fn spawn(program_label: &'static str, args: &[String]) -> Result<Self, S2Error> {
        let mut child = Command::new("ffmpeg")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| S2Error::Adapter(format!("failed to spawn `{program_label}` (ffmpeg): {e}")))?;

        let stdin = child.stdin.take();
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| S2Error::Adapter(format!("`{program_label}` stdout pipe unavailable")))?;
        let mut stderr = child.stderr.take();

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let stdout_thread = thread::Builder::new()
            .name(format!("s2-{program_label}-out"))
            .spawn(move || {
                let mut chunk = vec![0u8; PIPE_READ_CHUNK_BYTES];
                loop {
                    match stdout.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx.send(chunk[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|e| {
                let _ = child.kill();
                let _ = child.wait();
                S2Error::Adapter(format!("failed to spawn `{program_label}` stdout reader: {e}"))
            })?;

        let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let stderr_capture = Arc::clone(&stderr_buf);
        let stderr_thread = thread::Builder::new()
            .name(format!("s2-{program_label}-err"))
            .spawn(move || {
                if let Some(ref mut pipe) = stderr {
                    let mut tmp = [0u8; 4096];
                    loop {
                        match pipe.read(&mut tmp) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if let Ok(mut guard) = stderr_capture.lock()
                                    && guard.len() < MAX_STDERR_CAPTURE_BYTES
                                {
                                    let room = MAX_STDERR_CAPTURE_BYTES - guard.len();
                                    guard.extend_from_slice(&tmp[..n.min(room)]);
                                }
                            }
                        }
                    }
                }
            })
            .ok();

        Ok(Self {
            program_label,
            child,
            stdin,
            rx,
            stderr_buf,
            stdout_thread: Some(stdout_thread),
            stderr_thread,
        })
    }

    fn write_stdin(&mut self, data: &[u8]) -> Result<(), S2Error> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(S2Error::Adapter(format!(
                "`{}` encoder stdin is already closed",
                self.program_label
            )));
        };
        if let Err(err) = stdin.write_all(data).and_then(|()| stdin.flush()) {
            let detail = self.stderr_summary();
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(" ({detail})")
            };
            return Err(S2Error::Adapter(format!(
                "`{}` stdin write failed: {err}{suffix}",
                self.program_label
            )));
        }
        Ok(())
    }

    fn close_stdin(&mut self) {
        drop(self.stdin.take());
    }

    fn stderr_summary(&self) -> String {
        self.stderr_buf
            .lock()
            .map(|guard| String::from_utf8_lossy(&guard).trim().to_owned())
            .unwrap_or_default()
    }

    fn unexpected_eof_error(&self, context: &str) -> S2Error {
        let detail = self.stderr_summary();
        if detail.is_empty() {
            S2Error::Adapter(format!(
                "`{}` terminated unexpectedly while {context}",
                self.program_label
            ))
        } else {
            S2Error::Adapter(format!(
                "`{}` terminated unexpectedly while {context}: {detail}",
                self.program_label
            ))
        }
    }
}

impl Drop for FfmpegPipeProcess {
    fn drop(&mut self) {
        self.close_stdin();
        let deadline = Instant::now() + Duration::from_millis(100);
        let exited = loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break true,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                _ => break false,
            }
        };
        if !exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }
}

// ============================================================================
// STREAMING FFMPEG H.264 VIDEO ENCODER
// ============================================================================

/// Streaming Linux H.264 encoder backed by a persistent `ffmpeg` subprocess (`h264_nvenc`,
/// `h264_vaapi`, `h264_qsv`, or `libx264`).
///
/// Uses a background stdout reader thread pushing Annex-B chunks over an `mpsc` channel
/// so `stdin`/`stdout` pipes never deadlock. Extracts real `(sps, pps)` from the first
/// emitted Annex-B access unit and converts each frame to AVCC via [`annex_b_to_avcc`].
pub struct FfmpegH264Encoder {
    backend: LinuxH264Backend,
    proc: FfmpegPipeProcess,
    width: u32,
    height: u32,
    sps: Vec<u8>,
    pps: Vec<u8>,
    frames_written: u64,
}

impl FfmpegH264Encoder {
    /// Spawns a live streaming `ffmpeg` H.264 session using the requested [`LinuxH264Backend`]
    /// and [`VideoEncodeOptions`], bootstrapping SPS/PPS before returning.
    pub fn open_backend(
        backend: LinuxH264Backend,
        opts: VideoEncodeOptions,
    ) -> Result<Self, S2Error> {
        if opts.width == 0 || opts.height == 0 {
            return Err(S2Error::Adapter(format!(
                "H.264 encoder requires non-zero dimensions, got {}x{}",
                opts.width, opts.height
            )));
        }
        let (even_w, even_h) = align_even_dims(opts.width.max(2), opts.height.max(2));
        let normalized_opts = VideoEncodeOptions {
            width: even_w,
            height: even_h,
            fps: opts.fps.max(1),
            bitrate_kbps: opts.bitrate_kbps,
            hw: opts.hw,
        };
        let args = build_ffmpeg_h264_args_for_backend(backend, normalized_opts);
        let label = backend.label();
        let proc = FfmpegPipeProcess::spawn(label, &args)?;
        let mut enc = Self {
            backend,
            proc,
            width: even_w,
            height: even_h,
            sps: Vec::new(),
            pps: Vec::new(),
            frames_written: 0,
        };
        // Bootstrap up to 5 black frames so `ffmpeg`'s rawvideo demuxer and GPU encoder pipelines
        // (NVENC emits SPS/PPS on frame 2 with `-zerolatency 1 -delay 0`; VAAPI/QSV up to frame 4)
        // prime and emit real H.264 SPS & PPS before `Fmp4Muxer::init_segment()` is called.
        let black = vec![0u8; (even_w as usize) * (even_h as usize) * 3];
        for _ in 0..5 {
            let _ = enc.encode_rgb(&black, even_w, even_h, 3_000, true)?;
            if enc.sps.len() >= 4 && !enc.pps.is_empty() {
                break;
            }
        }
        if enc.sps.len() < 4 || enc.pps.is_empty() {
            let detail = enc.proc.stderr_summary();
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(" ({detail})")
            };
            return Err(S2Error::Adapter(format!(
                "{label} did not emit H.264 SPS/PPS parameter sets during bootstrap{suffix}"
            )));
        }
        Ok(enc)
    }

    /// Spawns a live streaming `ffmpeg` H.264 (`libx264`, Main profile, zerolatency) session.
    pub fn open(width: u32, height: u32, fps: u32) -> Result<Self, S2Error> {
        Self::open_backend(
            LinuxH264Backend::Libx264,
            VideoEncodeOptions {
                width,
                height,
                fps,
                bitrate_kbps: None,
                hw: HardwareAccel::Off,
            },
        )
    }
}

impl VideoEncoderSession for FfmpegH264Encoder {
    fn encoder_name(&self) -> &'static str {
        self.backend.label()
    }

    fn track_config(&self) -> H264TrackConfig {
        H264TrackConfig {
            width: self.width,
            height: self.height,
            timescale: 90_000,
            sps: self.sps.clone(),
            pps: self.pps.clone(),
        }
    }

    fn encode_rgb(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        duration_90k: u32,
        _force_keyframe: bool,
    ) -> Result<Option<EncodedVideoChunk>, S2Error> {
        let frame = fit_rgb24_to_dims(rgb, width, height, self.width, self.height)?;
        self.proc.write_stdin(&frame)?;
        self.frames_written = self.frames_written.saturating_add(1);

        let timeout = if self.frames_written == 1 {
            H264_FIRST_FRAME_TIMEOUT
        } else {
            H264_NEXT_FRAME_TIMEOUT
        };
        let deadline = Instant::now() + timeout;
        let mut annex_b = Vec::new();

        // Wait until at least one VCL NAL unit arrives for this frame.
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            match self.proc.rx.recv_timeout(deadline - now) {
                Ok(chunk) => {
                    annex_b.extend_from_slice(&chunk);
                    if has_h264_vcl_nal(&annex_b) {
                        // Drain any immediately trailing pipe chunks belonging to this access unit.
                        while let Ok(more) = self.proc.rx.recv_timeout(H264_COALESCE_WINDOW) {
                            annex_b.extend_from_slice(&more);
                        }
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    if annex_b.is_empty() {
                        return Err(self.proc.unexpected_eof_error("encoding H.264 frame"));
                    }
                    break;
                }
            }
        }

        if annex_b.is_empty() {
            return Ok(None);
        }

        Ok(extract_h264_chunk(
            &annex_b,
            &mut self.sps,
            &mut self.pps,
            duration_90k,
        ))
    }

    fn flush(&mut self) -> Result<Vec<EncodedVideoChunk>, S2Error> {
        self.proc.close_stdin();
        let deadline = Instant::now() + H264_FLUSH_TIMEOUT;
        let mut remaining = Vec::new();
        while Instant::now() < deadline {
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.proc.rx.recv_timeout(wait) {
                Ok(chunk) => remaining.extend_from_slice(&chunk),
                Err(_) => break,
            }
        }
        if remaining.is_empty() {
            return Ok(Vec::new());
        }
        Ok(extract_h264_chunk(&remaining, &mut self.sps, &mut self.pps, 3_000)
            .into_iter()
            .collect())
    }
}

// ============================================================================
// STREAMING FFMPEG AAC-LC AUDIO ENCODER
// ============================================================================

/// Streaming Linux AAC-LC encoder backed by a persistent `ffmpeg` subprocess.
///
/// Feeds PCM16LE to `stdin`, reads ADTS-framed bytes asynchronously from `stdout`,
/// and strips the 7- or 9-byte ADTS headers into raw AAC access units (`1024` samples/frame).
pub struct FfmpegAacEncoder {
    proc: FfmpegPipeProcess,
    sample_rate: u32,
    channels: u16,
    adts_buf: Vec<u8>,
    pending_samples: usize,
}

impl FfmpegAacEncoder {
    /// Spawns a live streaming `ffmpeg` AAC-LC (`-f adts`) encoder session.
    pub fn open(sample_rate: u32, channels: u16) -> Result<Self, S2Error> {
        if sample_rate == 0 || channels == 0 {
            return Err(S2Error::Adapter(format!(
                "AAC encoder requires non-zero sample_rate and channels, got {sample_rate} Hz / {channels} ch"
            )));
        }
        let args = build_ffmpeg_aac_args(sample_rate, channels);
        let proc = FfmpegPipeProcess::spawn("linux/ffmpeg-aac", &args)?;
        Ok(Self {
            proc,
            sample_rate,
            channels,
            adts_buf: Vec::new(),
            pending_samples: 0,
        })
    }
}

impl AudioEncoderSession for FfmpegAacEncoder {
    fn encoder_name(&self) -> &'static str {
        "linux/ffmpeg-aac"
    }

    fn track_config(&self) -> AacTrackConfig {
        AacTrackConfig {
            sample_rate: self.sample_rate,
            channels: self.channels,
            audio_specific_config: aac_lc_audio_specific_config(self.sample_rate, self.channels)
                .to_vec(),
        }
    }

    fn encode_pcm(
        &mut self,
        interleaved_f32: &[f32],
        gain: f32,
    ) -> Result<Vec<EncodedAudioChunk>, S2Error> {
        let pcm_bytes = f32_pcm_to_i16le_bytes(interleaved_f32, gain);
        if pcm_bytes.is_empty() {
            return Ok(Vec::new());
        }

        self.proc.write_stdin(&pcm_bytes)?;
        let ch = usize::from(self.channels.max(1));
        self.pending_samples = self.pending_samples.saturating_add(interleaved_f32.len() / ch);

        let mut received_any = false;
        loop {
            match self.proc.rx.try_recv() {
                Ok(chunk) => {
                    self.adts_buf.extend_from_slice(&chunk);
                    received_any = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !received_any && self.adts_buf.is_empty() {
                        return Err(self.proc.unexpected_eof_error("encoding AAC audio"));
                    }
                    break;
                }
            }
        }

        if !received_any && self.pending_samples >= AAC_FRAME_SAMPLES as usize {
            match self.proc.rx.recv_timeout(AUDIO_DRAIN_WAIT) {
                Ok(chunk) => {
                    self.adts_buf.extend_from_slice(&chunk);
                    while let Ok(more) = self.proc.rx.try_recv() {
                        self.adts_buf.extend_from_slice(&more);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    if self.adts_buf.is_empty() {
                        return Err(self.proc.unexpected_eof_error("encoding AAC audio"));
                    }
                }
            }
        }

        let raw_frames = strip_adts_frames(&mut self.adts_buf);
        if !raw_frames.is_empty() {
            self.pending_samples = self
                .pending_samples
                .saturating_sub(raw_frames.len() * (AAC_FRAME_SAMPLES as usize));
        }
        Ok(raw_frames
            .into_iter()
            .map(|data| EncodedAudioChunk {
                data,
                sample_count: AAC_FRAME_SAMPLES,
            })
            .collect())
    }
}

// ============================================================================
// STREAMING FFMPEG MP3 AUDIO ENCODER
// ============================================================================

/// Streaming Linux MP3 encoder backed by a persistent `ffmpeg` (`libmp3lame`) subprocess.
pub struct FfmpegMp3Encoder {
    proc: FfmpegPipeProcess,
    sample_rate: u32,
    channels: u16,
    pending_samples: usize,
}

impl FfmpegMp3Encoder {
    /// Spawns a live streaming `ffmpeg` MP3 (`libmp3lame`, 192 kbps) encoder session.
    pub fn open(sample_rate: u32, channels: u16) -> Result<Self, S2Error> {
        if sample_rate == 0 || channels == 0 {
            return Err(S2Error::Adapter(format!(
                "MP3 encoder requires non-zero sample_rate and channels, got {sample_rate} Hz / {channels} ch"
            )));
        }
        let args = build_ffmpeg_mp3_args(sample_rate, channels);
        let proc = FfmpegPipeProcess::spawn("linux/ffmpeg-mp3", &args)?;
        Ok(Self {
            proc,
            sample_rate,
            channels,
            pending_samples: 0,
        })
    }
}

impl AudioEncoderSession for FfmpegMp3Encoder {
    fn encoder_name(&self) -> &'static str {
        "linux/ffmpeg-mp3"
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
        let pcm_bytes = f32_pcm_to_i16le_bytes(interleaved_f32, gain);
        if pcm_bytes.is_empty() {
            return Ok(Vec::new());
        }

        self.proc.write_stdin(&pcm_bytes)?;
        let ch = usize::from(self.channels.max(1));
        self.pending_samples = self.pending_samples.saturating_add(interleaved_f32.len() / ch);

        let mut out = Vec::new();
        loop {
            match self.proc.rx.try_recv() {
                Ok(data) => {
                    if !data.is_empty() {
                        out.push(EncodedAudioChunk {
                            data,
                            sample_count: MP3_FRAME_SAMPLES,
                        });
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if out.is_empty() {
                        return Err(self.proc.unexpected_eof_error("encoding MP3 audio"));
                    }
                    break;
                }
            }
        }

        if out.is_empty() && self.pending_samples >= MP3_FRAME_SAMPLES as usize {
            match self.proc.rx.recv_timeout(AUDIO_DRAIN_WAIT) {
                Ok(data) => {
                    if !data.is_empty() {
                        out.push(EncodedAudioChunk {
                            data,
                            sample_count: MP3_FRAME_SAMPLES,
                        });
                    }
                    while let Ok(more) = self.proc.rx.try_recv() {
                        if !more.is_empty() {
                            out.push(EncodedAudioChunk {
                                data: more,
                                sample_count: MP3_FRAME_SAMPLES,
                            });
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.proc.unexpected_eof_error("encoding MP3 audio"));
                }
            }
        }

        if !out.is_empty() {
            self.pending_samples = self
                .pending_samples
                .saturating_sub(out.len() * (MP3_FRAME_SAMPLES as usize));
        }

        Ok(out)
    }
}

// ============================================================================
// LOCAL MEDIA FILE PROBING & STREAMING DEMUX/DECODE (WAV IN-PROCESS + FFMPEG)
// ============================================================================

fn is_wav_file_candidate(normalized_path: &str) -> bool {
    let low = normalized_path.to_ascii_lowercase();
    if low.ends_with(".wav") || low.ends_with(".wave") {
        return true;
    }
    if let Ok(mut file) = File::open(normalized_path) {
        let mut hdr = [0u8; 12];
        if file.read_exact(&mut hdr).is_ok() && &hdr[0..4] == b"RIFF" && &hdr[8..12] == b"WAVE" {
            return true;
        }
    }
    false
}

/// Builds `ffprobe` CLI arguments to inspect video/audio streams of a local media container.
pub fn build_ffprobe_media_args(path: &str) -> Vec<String> {
    vec![
        "-v".to_owned(),
        "error".to_owned(),
        "-show_entries".to_owned(),
        "stream=codec_type,width,height,r_frame_rate,avg_frame_rate,sample_rate,channels"
            .to_owned(),
        "-of".to_owned(),
        "default=noprint_wrappers=1".to_owned(),
        path.to_owned(),
    ]
}

/// Computes exact even output video dimensions respecting an optional downscale `target_width`.
pub fn compute_media_output_dims(
    src_w: u32,
    src_h: u32,
    target_width: Option<u32>,
) -> (u32, u32) {
    let sw = src_w.max(2);
    let sh = src_h.max(2);
    let (scaled_w, scaled_h) = match target_width {
        Some(tw) if tw > 0 && tw < sw => {
            let tw = tw.max(2);
            let th = ((u64::from(tw) * u64::from(sh) + u64::from(sw) / 2) / u64::from(sw)).max(2)
                as u32;
            (tw, th)
        }
        _ => (sw, sh),
    };
    align_even_dims(scaled_w, scaled_h)
}

/// Builds `ffmpeg` CLI arguments to decode a local media file's video track as tightly packed RGB24 frames.
pub fn build_ffmpeg_media_video_args(
    path: &str,
    out_w: u32,
    out_h: u32,
    loop_media: bool,
) -> Vec<String> {
    let (w, h) = align_even_dims(out_w.max(2), out_h.max(2));
    let mut args = vec!["-loglevel".to_owned(), "error".to_owned()];
    if loop_media {
        args.push("-stream_loop".to_owned());
        args.push("-1".to_owned());
    }
    args.extend([
        "-i".to_owned(),
        path.to_owned(),
        "-an".to_owned(),
        "-vf".to_owned(),
        format!("scale={w}:{h}"),
        "-f".to_owned(),
        "rawvideo".to_owned(),
        "-pix_fmt".to_owned(),
        "rgb24".to_owned(),
        "pipe:1".to_owned(),
    ]);
    args
}

/// Builds `ffmpeg` CLI arguments to decode a local media file's audio track as 48 kHz stereo `f32le` PCM.
pub fn build_ffmpeg_media_audio_args(path: &str, loop_media: bool) -> Vec<String> {
    let mut args = vec!["-loglevel".to_owned(), "error".to_owned()];
    if loop_media {
        args.push("-stream_loop".to_owned());
        args.push("-1".to_owned());
    }
    args.extend([
        "-i".to_owned(),
        path.to_owned(),
        "-vn".to_owned(),
        "-f".to_owned(),
        "f32le".to_owned(),
        "-ac".to_owned(),
        MEDIA_READER_AUDIO_CHANNELS.to_string(),
        "-ar".to_owned(),
        MEDIA_READER_AUDIO_SAMPLE_RATE.to_string(),
        "pipe:1".to_owned(),
    ]);
    args
}

fn parse_ffprobe_rate(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("N/A") {
        return None;
    }
    if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num: f64 = num_s.trim().parse().ok()?;
        let den: f64 = den_s.trim().parse().ok()?;
        if num > 0.0 && den > 0.0 && num.is_finite() && den.is_finite() {
            let fps = (num / den) as f32;
            if fps.is_finite() && fps > 0.0 {
                return Some(fps);
            }
        }
        return None;
    }
    let val: f64 = trimmed.parse().ok()?;
    if val > 0.0 && val.is_finite() {
        Some(val as f32)
    } else {
        None
    }
}

#[derive(Default)]
struct FfprobeStreamAcc {
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    r_frame_rate: Option<f32>,
    avg_frame_rate: Option<f32>,
    sample_rate_hz: Option<u32>,
    channels: Option<u16>,
}

impl FfprobeStreamAcc {
    fn flush_into(&mut self, out: &mut MediaFileProbe) {
        let Some(kind) = self.codec_type.take() else {
            *self = Self::default();
            return;
        };
        match kind.as_str() {
            "video" if !out.has_video => {
                out.has_video = true;
                out.width = self.width;
                out.height = self.height;
                out.fps = self.avg_frame_rate.or(self.r_frame_rate);
            }
            "audio" if !out.has_audio => {
                out.has_audio = true;
                out.sample_rate_hz = self.sample_rate_hz;
                out.channels = self.channels;
            }
            _ => {}
        }
        *self = Self::default();
    }
}

/// Parses `ffprobe -show_entries stream=codec_type,width,height,r_frame_rate,avg_frame_rate,sample_rate,channels -of default=noprint_wrappers=1`
/// output into a [`MediaFileProbe`].
pub fn parse_ffprobe_media_streams(stdout: &str) -> MediaFileProbe {
    let mut probe = MediaFileProbe {
        has_video: false,
        has_audio: false,
        width: None,
        height: None,
        fps: None,
        sample_rate_hz: None,
        channels: None,
        backend: "linux/ffprobe".to_owned(),
    };
    let mut cur = FfprobeStreamAcc::default();

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "[STREAM]" || line == "[/STREAM]" {
            cur.flush_into(&mut probe);
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "codec_type" => {
                if cur.codec_type.is_some() {
                    cur.flush_into(&mut probe);
                }
                cur.codec_type = Some(val.to_ascii_lowercase());
            }
            "width" => {
                if let Ok(w) = val.parse::<u32>()
                    && w > 0
                {
                    cur.width = Some(w);
                }
            }
            "height" => {
                if let Ok(h) = val.parse::<u32>()
                    && h > 0
                {
                    cur.height = Some(h);
                }
            }
            "r_frame_rate" => {
                if let Some(fps) = parse_ffprobe_rate(val) {
                    cur.r_frame_rate = Some(fps);
                }
            }
            "avg_frame_rate" => {
                if let Some(fps) = parse_ffprobe_rate(val) {
                    cur.avg_frame_rate = Some(fps);
                }
            }
            "sample_rate" => {
                if let Ok(sr) = val.parse::<u32>()
                    && sr > 0
                {
                    cur.sample_rate_hz = Some(sr);
                }
            }
            "channels" => {
                if let Ok(ch) = val.parse::<u16>()
                    && ch > 0
                {
                    cur.channels = Some(ch);
                }
            }
            _ => {}
        }
    }
    cur.flush_into(&mut probe);
    probe
}

fn parse_dimensions_token(token: &str) -> Option<(u32, u32)> {
    for word in token.split_whitespace() {
        let clean = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != 'x');
        let Some((w_s, h_s)) = clean.split_once('x') else {
            continue;
        };
        if !w_s.chars().all(|c| c.is_ascii_digit()) || !h_s.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let w: u32 = w_s.parse().ok()?;
        let h: u32 = h_s.parse().ok()?;
        if w >= 2 && h >= 2 {
            return Some((w, h));
        }
    }
    None
}

fn parse_ffmpeg_channel_layout(token: &str) -> Option<u16> {
    let low = token.trim().to_ascii_lowercase();
    let base = low.split('(').next().unwrap_or(&low).trim();
    match base {
        "mono" => Some(1),
        "stereo" | "downmix" => Some(2),
        "2.1" | "3.0" => Some(3),
        "quad" | "4.0" | "3.1" => Some(4),
        "5.0" | "4.1" => Some(5),
        "5.1" | "6.0" => Some(6),
        "6.1" | "7.0" => Some(7),
        "7.1" => Some(8),
        other => other
            .strip_suffix("channels")
            .or_else(|| other.strip_suffix("ch"))
            .and_then(|n| n.trim().parse::<u16>().ok())
            .filter(|&n| n > 0),
    }
}

/// Parses `ffmpeg -hide_banner -i <path>` stderr output into a [`MediaFileProbe`] when `ffprobe`
/// is unavailable.
pub fn parse_ffmpeg_probe_stderr(stderr: &str) -> MediaFileProbe {
    let mut probe = MediaFileProbe {
        has_video: false,
        has_audio: false,
        width: None,
        height: None,
        fps: None,
        sample_rate_hz: None,
        channels: None,
        backend: "linux/ffmpeg-probe".to_owned(),
    };

    for line in stderr.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("Stream #") {
            continue;
        }
        if !probe.has_video
            && let Some((_, rest)) = trimmed.split_once(": Video:")
        {
            probe.has_video = true;
            let mut fps_val: Option<f32> = None;
            let mut tbr_val: Option<f32> = None;
            for seg in rest.split(',') {
                let seg = seg.trim();
                if probe.width.is_none()
                    && let Some((w, h)) = parse_dimensions_token(seg)
                {
                    probe.width = Some(w);
                    probe.height = Some(h);
                }
                if let Some(num) = seg.strip_suffix(" fps") {
                    if let Ok(v) = num.trim().parse::<f32>()
                        && v.is_finite()
                        && v > 0.0
                    {
                        fps_val = Some(v);
                    }
                } else if let Some(num) = seg.strip_suffix(" tbr")
                    && let Ok(v) = num.trim().parse::<f32>()
                    && v.is_finite()
                    && v > 0.0
                {
                    tbr_val = Some(v);
                }
            }
            probe.fps = fps_val.or(tbr_val);
        } else if !probe.has_audio
            && let Some((_, rest)) = trimmed.split_once(": Audio:")
        {
            probe.has_audio = true;
            for seg in rest.split(',') {
                let seg = seg.trim();
                if probe.sample_rate_hz.is_none()
                    && let Some(num) = seg.strip_suffix(" Hz")
                    && let Ok(sr) = num.trim().parse::<u32>()
                    && sr > 0
                {
                    probe.sample_rate_hz = Some(sr);
                } else if probe.channels.is_none()
                    && let Some(ch) = parse_ffmpeg_channel_layout(seg)
                {
                    probe.channels = Some(ch);
                }
            }
        }
    }

    probe
}

fn apply_gray_in_place(rgb: &mut [u8]) {
    for px in rgb.as_chunks_mut::<3>().0 {
        let luma =
            ((54 * u32::from(px[0]) + 183 * u32::from(px[1]) + 19 * u32::from(px[2])) >> 8) as u8;
        px[0] = luma;
        px[1] = luma;
        px[2] = luma;
    }
}

fn sleep_until_or_stop(target: Instant, stop: &AtomicBool) -> bool {
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= target {
            return true;
        }
        let step = target.duration_since(now).min(Duration::from_millis(10));
        thread::sleep(step);
    }
    false
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn spawn_stderr_drain(
    label: &'static str,
    stderr: Option<std::process::ChildStderr>,
    buf: Arc<Mutex<Vec<u8>>>,
) -> Option<JoinHandle<()>> {
    let mut pipe = stderr?;
    thread::Builder::new()
        .name(format!("s2-{label}-err"))
        .spawn(move || {
            let mut tmp = [0u8; 4096];
            loop {
                match pipe.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut guard) = buf.lock()
                            && guard.len() < MAX_STDERR_CAPTURE_BYTES
                        {
                            let room = MAX_STDERR_CAPTURE_BYTES - guard.len();
                            guard.extend_from_slice(&tmp[..n.min(room)]);
                        }
                    }
                }
            }
        })
        .ok()
}

struct FfmpegMediaFileReader {
    probe: MediaFileProbe,
    rx: Option<mpsc::Receiver<Result<MediaFilePacket, S2Error>>>,
    stop: Arc<AtomicBool>,
    children: Vec<Child>,
    threads: Vec<JoinHandle<()>>,
    eof: bool,
}

impl FfmpegMediaFileReader {
    fn open(
        normalized_path: String,
        file_probe: MediaFileProbe,
        opts: &MediaFileOpenOptions,
    ) -> Result<Self, S2Error> {
        let read_video = opts.want_video && file_probe.has_video;
        let read_audio = opts.want_audio && file_probe.has_audio;
        let label = image_label_from_path(&normalized_path);

        let mut active_probe = file_probe.clone();
        active_probe.backend = "linux/ffmpeg-reader".to_owned();

        let video_plan = if read_video {
            let src_w = file_probe.width.ok_or_else(|| {
                S2Error::Adapter(format!(
                    "media file `{normalized_path}` has a video stream with unknown width"
                ))
            })?;
            let src_h = file_probe.height.ok_or_else(|| {
                S2Error::Adapter(format!(
                    "media file `{normalized_path}` has a video stream with unknown height"
                ))
            })?;
            let (out_w, out_h) = compute_media_output_dims(src_w, src_h, opts.target_width);
            active_probe.width = Some(out_w);
            active_probe.height = Some(out_h);
            Some((src_w, src_h, out_w, out_h, file_probe.fps.unwrap_or(30.0)))
        } else {
            None
        };

        if read_audio {
            active_probe.sample_rate_hz = Some(MEDIA_READER_AUDIO_SAMPLE_RATE);
            active_probe.channels = Some(u16::from(MEDIA_READER_AUDIO_CHANNELS));
        }

        let active_count = usize::from(read_video) + usize::from(read_audio);
        if active_count == 0 {
            return Ok(Self {
                probe: active_probe,
                rx: None,
                stop: Arc::new(AtomicBool::new(true)),
                children: Vec::new(),
                threads: Vec::new(),
                eof: true,
            });
        }

        let (tx, rx) =
            mpsc::sync_channel::<Result<MediaFilePacket, S2Error>>(MEDIA_READER_CHANNEL_CAPACITY);
        let stop = Arc::new(AtomicBool::new(false));
        let remaining_tracks = Arc::new(AtomicUsize::new(active_count));

        let mut reader = Self {
            probe: active_probe,
            rx: Some(rx),
            stop: Arc::clone(&stop),
            children: Vec::with_capacity(active_count),
            threads: Vec::with_capacity(active_count * 2),
            eof: false,
        };

        if let Some((src_w, src_h, out_w, out_h, fps)) = video_plan {
            let args =
                build_ffmpeg_media_video_args(&normalized_path, out_w, out_h, opts.loop_media);
            let mut child = Command::new("ffmpeg")
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| {
                    S2Error::Adapter(format!(
                        "failed to spawn `ffmpeg` video reader for `{normalized_path}`: {e}"
                    ))
                })?;

            let mut stdout = child.stdout.take().ok_or_else(|| {
                let _ = child.kill();
                let _ = child.wait();
                S2Error::Adapter("`ffmpeg` video reader stdout pipe unavailable".to_owned())
            })?;
            let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
            let stderr_handle =
                spawn_stderr_drain("media-vid", child.stderr.take(), Arc::clone(&stderr_buf));
            reader.children.push(child);
            if let Some(h) = stderr_handle {
                reader.threads.push(h);
            }

            let frame_bytes = (out_w as usize)
                .checked_mul(out_h as usize)
                .and_then(|px| px.checked_mul(3))
                .ok_or_else(|| {
                    S2Error::Adapter(format!("video frame buffer overflow for {out_w}x{out_h}"))
                })?;
            let fps_f64 = f64::from(fps).clamp(1.0, 240.0);
            let frame_interval = Duration::from_secs_f64(1.0 / fps_f64);
            let color_mode = opts.color_mode;
            let loop_media = opts.loop_media;
            let monitor_id = label.clone();
            let path_for_err = normalized_path.clone();
            let v_tx: SyncSender<Result<MediaFilePacket, S2Error>> = tx.clone();
            let v_stop = Arc::clone(&stop);
            let v_rem = Arc::clone(&remaining_tracks);

            let handle = thread::Builder::new()
                .name("s2-linux-media-vid".to_owned())
                .spawn(move || {
                    let mut frame_idx: u64 = 0;
                    let mut next_emit: Option<Instant> = None;
                    let mut buf = vec![0u8; frame_bytes];

                    while !v_stop.load(Ordering::Relaxed) {
                        match read_exact_or_eof(&mut stdout, &mut buf) {
                            Ok(n) if n == frame_bytes => {
                                if loop_media {
                                    let now = Instant::now();
                                    if let Some(target) = next_emit {
                                        if !sleep_until_or_stop(target, &v_stop) {
                                            break;
                                        }
                                        let after = Instant::now();
                                        if after.duration_since(target)
                                            > Duration::from_millis(120)
                                        {
                                            next_emit = Some(after + frame_interval);
                                        } else {
                                            next_emit = Some(target + frame_interval);
                                        }
                                    } else {
                                        next_emit = Some(now + frame_interval);
                                    }
                                }

                                let mut rgb = buf.clone();
                                if color_mode == DisplayColorMode::Gray {
                                    apply_gray_in_place(&mut rgb);
                                }
                                let pts_ms =
                                    ((frame_idx as f64) * 1000.0 / fps_f64).round() as u64;
                                frame_idx = frame_idx.saturating_add(1);

                                let pkt = MediaFilePacket::VideoFrame {
                                    image: RawDisplayImage {
                                        monitor_id: monitor_id.clone(),
                                        width: out_w,
                                        height: out_h,
                                        native_width: src_w,
                                        native_height: src_h,
                                        rgb,
                                    },
                                    pts_ms,
                                };
                                if v_tx.send(Ok(pkt)).is_err() {
                                    break;
                                }
                            }
                            Ok(_) => {
                                if frame_idx == 0 && !v_stop.load(Ordering::Relaxed) {
                                    let detail = stderr_buf
                                        .lock()
                                        .map(|g| String::from_utf8_lossy(&g).trim().to_owned())
                                        .unwrap_or_default();
                                    if !detail.is_empty() {
                                        let _ = v_tx.send(Err(S2Error::Adapter(format!(
                                            "`ffmpeg` video decode failed for `{path_for_err}`: {detail}"
                                        ))));
                                    }
                                }
                                break;
                            }
                            Err(err) => {
                                if !v_stop.load(Ordering::Relaxed) {
                                    let _ = v_tx.send(Err(S2Error::Adapter(format!(
                                        "failed reading `ffmpeg` video stream for `{path_for_err}`: {err}"
                                    ))));
                                }
                                break;
                            }
                        }
                    }

                    if v_rem.fetch_sub(1, Ordering::AcqRel) == 1 && !v_stop.load(Ordering::Relaxed)
                    {
                        let _ = v_tx.send(Ok(MediaFilePacket::EndOfStream));
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn `ffmpeg` video reader thread: {e}"))
                })?;
            reader.threads.push(handle);
        }

        if read_audio {
            let args = build_ffmpeg_media_audio_args(&normalized_path, opts.loop_media);
            let mut child = Command::new("ffmpeg")
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| {
                    S2Error::Adapter(format!(
                        "failed to spawn `ffmpeg` audio reader for `{normalized_path}`: {e}"
                    ))
                })?;

            let mut stdout = child.stdout.take().ok_or_else(|| {
                let _ = child.kill();
                let _ = child.wait();
                S2Error::Adapter("`ffmpeg` audio reader stdout pipe unavailable".to_owned())
            })?;
            let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
            let stderr_handle =
                spawn_stderr_drain("media-aud", child.stderr.take(), Arc::clone(&stderr_buf));
            reader.children.push(child);
            if let Some(h) = stderr_handle {
                reader.threads.push(h);
            }

            let loop_media = opts.loop_media;
            let device_id = label;
            let path_for_err = normalized_path;
            let a_tx = tx.clone();
            let a_stop = Arc::clone(&stop);
            let a_rem = Arc::clone(&remaining_tracks);

            let handle = thread::Builder::new()
                .name("s2-linux-media-aud".to_owned())
                .spawn(move || {
                    let frame_bytes = usize::from(MEDIA_READER_AUDIO_CHANNELS) * 4;
                    let mut buf = vec![0u8; MEDIA_READER_AUDIO_CHUNK_BYTES];
                    let mut chunks_emitted: u64 = 0;
                    let mut next_emit: Option<Instant> = None;

                    while !a_stop.load(Ordering::Relaxed) {
                        match read_exact_or_eof(&mut stdout, &mut buf) {
                            Ok(n) => {
                                let usable = (n / frame_bytes) * frame_bytes;
                                if usable == 0 {
                                    if chunks_emitted == 0 && !a_stop.load(Ordering::Relaxed) {
                                        let detail = stderr_buf
                                            .lock()
                                            .map(|g| String::from_utf8_lossy(&g).trim().to_owned())
                                            .unwrap_or_default();
                                        if !detail.is_empty() {
                                            let _ = a_tx.send(Err(S2Error::Adapter(format!(
                                                "`ffmpeg` audio decode failed for `{path_for_err}`: {detail}"
                                            ))));
                                        }
                                    }
                                    break;
                                }

                                if loop_media {
                                    let now = Instant::now();
                                    if let Some(target) = next_emit {
                                        if !sleep_until_or_stop(target, &a_stop) {
                                            break;
                                        }
                                        let after = Instant::now();
                                        if after.duration_since(target)
                                            > Duration::from_millis(120)
                                        {
                                            next_emit =
                                                Some(after + MEDIA_READER_AUDIO_CHUNK_DURATION);
                                        } else {
                                            next_emit =
                                                Some(target + MEDIA_READER_AUDIO_CHUNK_DURATION);
                                        }
                                    } else {
                                        next_emit = Some(now + MEDIA_READER_AUDIO_CHUNK_DURATION);
                                    }
                                }

                                let mut samples = Vec::with_capacity(usable / 4);
                                for b in buf[..usable].as_chunks::<4>().0 {
                                    let v = f32::from_le_bytes(*b);
                                    samples.push(if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) });
                                }
                                chunks_emitted = chunks_emitted.saturating_add(1);

                                let pkt = MediaFilePacket::AudioChunk(RawAudioChunk {
                                    device_id: device_id.clone(),
                                    sample_rate_hz: MEDIA_READER_AUDIO_SAMPLE_RATE,
                                    native_channels: MEDIA_READER_AUDIO_CHANNELS,
                                    samples,
                                });
                                if a_tx.send(Ok(pkt)).is_err() {
                                    break;
                                }
                                if n < buf.len() {
                                    break;
                                }
                            }
                            Err(err) => {
                                if !a_stop.load(Ordering::Relaxed) {
                                    let _ = a_tx.send(Err(S2Error::Adapter(format!(
                                        "failed reading `ffmpeg` audio stream for `{path_for_err}`: {err}"
                                    ))));
                                }
                                break;
                            }
                        }
                    }

                    if a_rem.fetch_sub(1, Ordering::AcqRel) == 1 && !a_stop.load(Ordering::Relaxed)
                    {
                        let _ = a_tx.send(Ok(MediaFilePacket::EndOfStream));
                    }
                })
                .map_err(|e| {
                    S2Error::Adapter(format!("failed to spawn `ffmpeg` audio reader thread: {e}"))
                })?;
            reader.threads.push(handle);
        }

        drop(tx);
        Ok(reader)
    }
}

impl MediaFileReaderSession for FfmpegMediaFileReader {
    fn probe(&self) -> &MediaFileProbe {
        &self.probe
    }

    fn next_packet(&mut self) -> Result<MediaFilePacket, S2Error> {
        if self.eof {
            return Ok(MediaFilePacket::EndOfStream);
        }
        let Some(rx) = self.rx.as_ref() else {
            self.eof = true;
            return Ok(MediaFilePacket::EndOfStream);
        };
        match rx.recv() {
            Ok(Ok(MediaFilePacket::EndOfStream)) | Err(_) => {
                self.eof = true;
                Ok(MediaFilePacket::EndOfStream)
            }
            Ok(Ok(pkt)) => Ok(pkt),
            Ok(Err(err)) => {
                self.eof = true;
                Err(err)
            }
        }
    }
}

impl Drop for FfmpegMediaFileReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Drop receiver first so any reader thread blocked on bounded `tx.send(...)` exits immediately.
        drop(self.rx.take());
        // Terminate and reap any still-running `ffmpeg` child processes so stdout/stderr close cleanly.
        for child in &mut self.children {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

// ============================================================================
// PROBE-GATED ADAPTER ENTRYPOINTS (CRISP CapabilityUnavailable FALLBACKS)
// ============================================================================

/// Opens an H.264 encoder using an explicit [`LinuxMediaProbe`] and [`VideoEncodeOptions`]
/// (deterministic for unit tests).
pub fn open_h264_encoder_with_options_and_probe(
    probe: LinuxMediaProbe,
    host: &str,
    opts: VideoEncodeOptions,
) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
    if !probe.has_ffmpeg {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.h264".into(),
            host: host.to_owned(),
            reason: "Linux H.264 video encoding requires `ffmpeg` in PATH (install e.g. `sudo apt install ffmpeg`); or try sibling formats `as mjpeg`, `as png`, or `as jpeg`".into(),
            siblings: vec![
                "multipart/x-mixed-replace".into(),
                "image/png".into(),
                "image/jpeg".into(),
            ],
        });
    }

    let candidates = select_linux_h264_candidates(&probe, opts.hw);
    if candidates.is_empty() {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.h264".into(),
            host: host.to_owned(),
            reason: "hardware H.264 encoding (`hw=on`) requested, but no Linux GPU H.264 encoder (`h264_nvenc` + `/dev/nvidia*`, `h264_vaapi` + `/dev/dri/renderD128`, or `h264_qsv` + `/dev/dri/renderD128`) was detected; retry with `hw=auto` or `hw=off` for software `libx264`".into(),
            siblings: vec![
                "multipart/x-mixed-replace".into(),
                "image/png".into(),
                "image/jpeg".into(),
            ],
        });
    }

    let mut failures: Vec<String> = Vec::new();
    for backend in candidates {
        match FfmpegH264Encoder::open_backend(backend, opts) {
            Ok(enc) => return Ok(Box::new(enc)),
            Err(err) => {
                failures.push(format!("{}: {err}", backend.label()));
            }
        }
    }

    if opts.hw == HardwareAccel::On {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.h264".into(),
            host: host.to_owned(),
            reason: format!(
                "hardware H.264 encoding (`hw=on`) failed across all probed Linux GPU encoders ({}); retry with `hw=auto` or `hw=off` for software `libx264`",
                failures.join("; ")
            ),
            siblings: vec![
                "multipart/x-mixed-replace".into(),
                "image/png".into(),
                "image/jpeg".into(),
            ],
        });
    }

    Err(S2Error::Adapter(format!(
        "all Linux H.264 encoder candidates failed: {}",
        failures.join("; ")
    )))
}

/// Opens an H.264 encoder using the cached Linux media probe and explicit [`VideoEncodeOptions`].
pub fn open_h264_encoder_with_options(
    cache: &OnceLock<LinuxMediaProbe>,
    host: &str,
    opts: VideoEncodeOptions,
) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
    let probe = *cache.get_or_init(probe_linux_media);
    open_h264_encoder_with_options_and_probe(probe, host, opts)
}

/// Opens an H.264 encoder using an explicit [`LinuxMediaProbe`] (deterministic for unit tests).
pub fn open_h264_encoder_with_probe(
    probe: LinuxMediaProbe,
    host: &str,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
    open_h264_encoder_with_options_and_probe(
        probe,
        host,
        VideoEncodeOptions {
            width,
            height,
            fps,
            bitrate_kbps: None,
            hw: HardwareAccel::Auto,
        },
    )
}

/// Opens an H.264 encoder using the cached Linux media probe.
pub fn open_h264_encoder(
    cache: &OnceLock<LinuxMediaProbe>,
    host: &str,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<Box<dyn VideoEncoderSession>, S2Error> {
    let probe = *cache.get_or_init(probe_linux_media);
    open_h264_encoder_with_probe(probe, host, width, height, fps)
}

/// Probes a local media file on disk using an explicit [`LinuxMediaProbe`] (deterministic for tests).
///
/// - `.wav` / `.wave` (or `RIFF....WAVE`) files are probed in-process with zero external tools.
/// - Other containers (`.mkv`, `.mp4`, `.webm`, `.mov`, `.avi`, `.flac`, `.mp3`, `.ogg`, `.m4a`, ...)
///   are probed via `ffprobe` (or `ffmpeg -hide_banner -i` fallback when `ffprobe` is absent).
pub fn probe_media_file_with_probe(
    probe: LinuxMediaProbe,
    host: &str,
    path: &str,
) -> Result<MediaFileProbe, S2Error> {
    let normalized = normalize_file_path(path);
    if is_wav_file_candidate(&normalized) {
        return probe_wav_file(&normalized);
    }

    if !probe.has_ffprobe && !probe.has_ffmpeg {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: host.to_owned(),
            reason: format!(
                "probing media file `{normalized}` requires `ffmpeg`/`ffprobe` in PATH (install e.g. `sudo apt install ffmpeg`); `.wav` files work in-process without `ffmpeg`, while `.mkv`/`.mp4`/`.mp3`/`.flac` require `ffmpeg`"
            ),
            siblings: vec![
                "system.display.capture".into(),
                "system.audio.playback.spectrum".into(),
            ],
        });
    }

    if let Err(err) = fs::metadata(&normalized) {
        return Err(S2Error::Adapter(format!(
            "failed to read media file `{normalized}`: {err}"
        )));
    }

    let mut ffprobe_err: Option<String> = None;
    if probe.has_ffprobe {
        let args = build_ffprobe_media_args(&normalized);
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        match run_cmd_capture_bounded(
            "ffprobe",
            &arg_refs,
            MEDIA_PROBE_TIMEOUT,
            MAX_MEDIA_PROBE_BYTES,
        ) {
            Ok(out) if out.success => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let parsed = parse_ffprobe_media_streams(&stdout);
                if parsed.has_video || parsed.has_audio {
                    return Ok(parsed);
                }
                ffprobe_err = Some(format!(
                    "`ffprobe` found no video or audio streams in `{normalized}`"
                ));
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                ffprobe_err = Some(format!("`ffprobe` failed: {}", stderr.trim()));
            }
            Err(err) => {
                ffprobe_err = Some(format!("`ffprobe` execution error: {err}"));
            }
        }
    }

    if probe.has_ffmpeg {
        match run_cmd_capture_bounded(
            "ffmpeg",
            &["-hide_banner", "-i", &normalized],
            MEDIA_PROBE_TIMEOUT,
            MAX_MEDIA_PROBE_BYTES,
        ) {
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let parsed = parse_ffmpeg_probe_stderr(&stderr);
                if parsed.has_video || parsed.has_audio {
                    return Ok(parsed);
                }
                return Err(S2Error::Adapter(format!(
                    "`ffmpeg` found no readable video or audio streams in `{normalized}`: {}",
                    stderr.trim()
                )));
            }
            Err(err) => {
                let prefix = ffprobe_err
                    .map(|e| format!("{e}; fallback "))
                    .unwrap_or_default();
                return Err(S2Error::Adapter(format!(
                    "{prefix}`ffmpeg` probe error for `{normalized}`: {err}"
                )));
            }
        }
    }

    Err(S2Error::Adapter(ffprobe_err.unwrap_or_else(|| {
        format!("failed to probe media file `{normalized}`")
    })))
}

/// Probes a local media file on disk using the cached Linux media probe.
pub fn probe_media_file(
    cache: &OnceLock<LinuxMediaProbe>,
    host: &str,
    path: &str,
) -> Result<MediaFileProbe, S2Error> {
    let probe = *cache.get_or_init(probe_linux_media);
    probe_media_file_with_probe(probe, host, path)
}

/// Opens a streaming local media file reader using an explicit [`LinuxMediaProbe`]
/// (deterministic for unit tests).
///
/// - `.wav` / `.wave` (or `RIFF....WAVE`) files open in-process via [`open_wav_media_reader`]
///   with zero `ffmpeg` requirement.
/// - Other containers demux & decode via cleanly bounded `ffmpeg` subprocess(es).
pub fn open_media_file_with_probe(
    probe: LinuxMediaProbe,
    host: &str,
    opts: MediaFileOpenOptions,
) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
    let normalized = normalize_file_path(&opts.path);
    if is_wav_file_candidate(&normalized) {
        return open_wav_media_reader(MediaFileOpenOptions {
            path: normalized,
            ..opts
        });
    }

    if !probe.has_ffmpeg {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.file.read".into(),
            host: host.to_owned(),
            reason: format!(
                "opening media file `{normalized}` requires `ffmpeg` in PATH (install e.g. `sudo apt install ffmpeg`); `.wav` files work in-process without `ffmpeg`, while `.mkv`/`.mp4`/`.mp3`/`.flac` require `ffmpeg`"
            ),
            siblings: vec![
                "system.display.capture".into(),
                "system.audio.playback.spectrum".into(),
            ],
        });
    }

    let file_probe = probe_media_file_with_probe(probe, host, &normalized)?;
    let reader = FfmpegMediaFileReader::open(normalized, file_probe, &opts)?;
    Ok(Box::new(reader))
}

/// Opens a streaming local media file reader using the cached Linux media probe.
pub fn open_media_file(
    cache: &OnceLock<LinuxMediaProbe>,
    host: &str,
    opts: MediaFileOpenOptions,
) -> Result<Box<dyn MediaFileReaderSession>, S2Error> {
    let probe = *cache.get_or_init(probe_linux_media);
    open_media_file_with_probe(probe, host, opts)
}

/// Opens an AAC-LC encoder using an explicit [`LinuxMediaProbe`] (deterministic for unit tests).
pub fn open_aac_encoder_with_probe(
    probe: LinuxMediaProbe,
    host: &str,
    sample_rate: u32,
    channels: u16,
) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
    if !probe.has_ffmpeg {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.aac".into(),
            host: host.to_owned(),
            reason: "Linux AAC audio encoding requires `ffmpeg` in PATH (install e.g. `sudo apt install ffmpeg`); or try sibling format `as wav`".into(),
            siblings: vec!["audio/wav".into()],
        });
    }
    Ok(Box::new(FfmpegAacEncoder::open(sample_rate, channels)?))
}

/// Opens an AAC-LC encoder using the cached Linux media probe.
pub fn open_aac_encoder(
    cache: &OnceLock<LinuxMediaProbe>,
    host: &str,
    sample_rate: u32,
    channels: u16,
) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
    let probe = *cache.get_or_init(probe_linux_media);
    open_aac_encoder_with_probe(probe, host, sample_rate, channels)
}

/// Opens an MP3 encoder using an explicit [`LinuxMediaProbe`] (deterministic for unit tests).
pub fn open_mp3_encoder_with_probe(
    probe: LinuxMediaProbe,
    host: &str,
    sample_rate: u32,
    channels: u16,
) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
    if !probe.has_ffmpeg {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "media.codec.mp3".into(),
            host: host.to_owned(),
            reason: "Linux MP3 audio encoding requires `ffmpeg` in PATH (install e.g. `sudo apt install ffmpeg`); or try sibling format `as wav`".into(),
            siblings: vec!["audio/wav".into()],
        });
    }
    Ok(Box::new(FfmpegMp3Encoder::open(sample_rate, channels)?))
}

/// Opens an MP3 encoder using the cached Linux media probe.
pub fn open_mp3_encoder(
    cache: &OnceLock<LinuxMediaProbe>,
    host: &str,
    sample_rate: u32,
    channels: u16,
) -> Result<Box<dyn AudioEncoderSession>, S2Error> {
    let probe = *cache.get_or_init(probe_linux_media);
    open_mp3_encoder_with_probe(probe, host, sample_rate, channels)
}

// ============================================================================
// PURE UNIT TESTS (RUNNABLE ON WINDOWS AND LINUX)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn build_adts_packet(payload: &[u8], with_crc: bool) -> Vec<u8> {
        let header_len = if with_crc { 9 } else { 7 };
        let frame_len = header_len + payload.len();
        let protection_absent: u8 = if with_crc { 0 } else { 1 };
        let profile: u8 = 1; // AAC-LC
        let sr_idx: u8 = 3; // 48 kHz
        let ch_cfg: u8 = 2; // stereo

        let mut out = Vec::with_capacity(frame_len);
        out.push(0xFF);
        out.push(0xF0 | protection_absent);
        out.push(((profile & 0x03) << 6) | ((sr_idx & 0x0F) << 2) | ((ch_cfg >> 2) & 0x01));
        out.push(((ch_cfg & 0x03) << 6) | (((frame_len >> 11) & 0x03) as u8));
        out.push(((frame_len >> 3) & 0xFF) as u8);
        out.push((((frame_len & 0x07) as u8) << 5) | 0x1F);
        out.push(0xFC);
        if with_crc {
            out.push(0xDE);
            out.push(0xAD);
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn build_linux_media_codecs_all_combinations() {
        let none = LinuxMediaProbe::default();
        assert_eq!(
            build_linux_media_codecs(none),
            vec!["rust/png-decode", "rust/fmp4-muxer", "rust/wav"]
        );

        let sw_ffmpeg = LinuxMediaProbe {
            has_ffmpeg: true,
            ..LinuxMediaProbe::default()
        };
        assert_eq!(
            build_linux_media_codecs(sw_ffmpeg),
            vec![
                "linux/ffmpeg-h264",
                "linux/ffmpeg-aac",
                "linux/ffmpeg-mp3",
                "linux/ffmpeg-decode",
                "rust/png-decode",
                "rust/fmp4-muxer",
                "rust/wav",
            ]
        );

        let convert_only = LinuxMediaProbe {
            has_convert: true,
            ..LinuxMediaProbe::default()
        };
        assert_eq!(
            build_linux_media_codecs(convert_only),
            vec![
                "linux/imagemagick-decode",
                "rust/png-decode",
                "rust/fmp4-muxer",
                "rust/wav",
            ]
        );

        let full_hw = LinuxMediaProbe {
            has_ffmpeg: true,
            has_ffprobe: true,
            has_convert: true,
            has_h264_nvenc: true,
            has_h264_vaapi: true,
            has_h264_qsv: true,
        };
        assert_eq!(
            build_linux_media_codecs(full_hw),
            vec![
                "linux/ffmpeg-h264-nvenc",
                "linux/ffmpeg-h264-vaapi",
                "linux/ffmpeg-h264-qsv",
                "linux/ffmpeg-h264",
                "linux/ffmpeg-aac",
                "linux/ffmpeg-mp3",
                "linux/ffmpeg-decode",
                "linux/imagemagick-decode",
                "rust/png-decode",
                "rust/fmp4-muxer",
                "rust/wav",
            ]
        );
    }

    #[test]
    fn parse_ffmpeg_h264_encoders_fixtures() {
        let all_hw = "\
Encoders:
 V..... = Video
 A..... = Audio
 S..... = Subtitle
 ------
 V....D libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 (codec h264)
 V..... h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V..... h264_qsv             H.264 / AVC / MPEG-4 AVC (Intel Quick Sync Video) (codec h264)
 A....D aac                  AAC (Advanced Audio Coding)
";
        assert_eq!(parse_ffmpeg_h264_encoders(all_hw), (true, true, true));

        let vaapi_only = "\
 V....D libx264              libx264 H.264
 V....D h264_vaapi           H.264/AVC (VAAPI) (codec h264)
";
        assert_eq!(parse_ffmpeg_h264_encoders(vaapi_only), (false, true, false));

        let sw_only = "\
Encoders:
 V..... = Video
 ------
 V....D libx264              libx264 H.264 (not h264_nvenc)
 V....D libopenh264          OpenH264
";
        assert_eq!(parse_ffmpeg_h264_encoders(sw_only), (false, false, false));
    }

    #[test]
    fn select_linux_h264_candidates_matrix() {
        let no_ffmpeg = LinuxMediaProbe::default();
        assert!(select_linux_h264_candidates(&no_ffmpeg, HardwareAccel::Auto).is_empty());
        assert!(select_linux_h264_candidates(&no_ffmpeg, HardwareAccel::On).is_empty());
        assert!(select_linux_h264_candidates(&no_ffmpeg, HardwareAccel::Off).is_empty());

        let sw_only = LinuxMediaProbe {
            has_ffmpeg: true,
            ..LinuxMediaProbe::default()
        };
        assert_eq!(
            select_linux_h264_candidates(&sw_only, HardwareAccel::Auto),
            vec![LinuxH264Backend::Libx264]
        );
        assert!(select_linux_h264_candidates(&sw_only, HardwareAccel::On).is_empty());
        assert_eq!(
            select_linux_h264_candidates(&sw_only, HardwareAccel::Off),
            vec![LinuxH264Backend::Libx264]
        );

        let all_hw = LinuxMediaProbe {
            has_ffmpeg: true,
            has_h264_nvenc: true,
            has_h264_vaapi: true,
            has_h264_qsv: true,
            ..LinuxMediaProbe::default()
        };
        assert_eq!(
            select_linux_h264_candidates(&all_hw, HardwareAccel::Auto),
            vec![
                LinuxH264Backend::Nvenc,
                LinuxH264Backend::Vaapi,
                LinuxH264Backend::Qsv,
                LinuxH264Backend::Libx264,
            ]
        );
        assert_eq!(
            select_linux_h264_candidates(&all_hw, HardwareAccel::On),
            vec![
                LinuxH264Backend::Nvenc,
                LinuxH264Backend::Vaapi,
                LinuxH264Backend::Qsv,
            ]
        );
        assert_eq!(
            select_linux_h264_candidates(&all_hw, HardwareAccel::Off),
            vec![LinuxH264Backend::Libx264]
        );

        let vaapi_qsv = LinuxMediaProbe {
            has_ffmpeg: true,
            has_h264_vaapi: true,
            has_h264_qsv: true,
            ..LinuxMediaProbe::default()
        };
        assert_eq!(
            select_linux_h264_candidates(&vaapi_qsv, HardwareAccel::Auto),
            vec![
                LinuxH264Backend::Vaapi,
                LinuxH264Backend::Qsv,
                LinuxH264Backend::Libx264,
            ]
        );
        assert_eq!(
            select_linux_h264_candidates(&vaapi_qsv, HardwareAccel::On),
            vec![LinuxH264Backend::Vaapi, LinuxH264Backend::Qsv]
        );

        assert_eq!(LinuxH264Backend::Nvenc.label(), "linux/ffmpeg-h264-nvenc");
        assert_eq!(LinuxH264Backend::Vaapi.label(), "linux/ffmpeg-h264-vaapi");
        assert_eq!(LinuxH264Backend::Qsv.label(), "linux/ffmpeg-h264-qsv");
        assert_eq!(LinuxH264Backend::Libx264.label(), "linux/ffmpeg-h264");
    }

    #[test]
    fn build_ffmpeg_h264_args_for_all_backends_with_and_without_bitrate() {
        let base = VideoEncodeOptions {
            width: 1920,
            height: 1080,
            fps: 30,
            bitrate_kbps: None,
            hw: HardwareAccel::Auto,
        };
        let with_br = VideoEncodeOptions {
            bitrate_kbps: Some(4_000),
            ..base
        };

        let nvenc = build_ffmpeg_h264_args_for_backend(LinuxH264Backend::Nvenc, base);
        assert!(nvenc.windows(2).any(|w| w == ["-c:v", "h264_nvenc"]));
        assert!(nvenc.windows(2).any(|w| w == ["-preset", "p1"]));
        assert!(nvenc.windows(2).any(|w| w == ["-tune", "ull"]));
        assert!(nvenc.windows(2).any(|w| w == ["-rc", "cbr"]));
        assert!(nvenc.windows(2).any(|w| w == ["-pix_fmt", "yuv420p"]));
        assert!(nvenc.windows(2).any(|w| w == ["-g", "30"]));
        assert!(nvenc.windows(2).any(|w| w == ["-bf", "0"]));
        assert!(nvenc.windows(2).any(|w| w == ["-zerolatency", "1"]));
        assert!(nvenc.windows(2).any(|w| w == ["-delay", "0"]));
        assert!(nvenc.windows(2).any(|w| w == ["-flush_packets", "1"]));
        assert!(!nvenc.iter().any(|a| a == "-b:v"));

        let nvenc_br = build_ffmpeg_h264_args_for_backend(LinuxH264Backend::Nvenc, with_br);
        assert!(nvenc_br.windows(2).any(|w| w == ["-b:v", "4000k"]));
        assert!(nvenc_br.windows(2).any(|w| w == ["-maxrate", "4000k"]));
        assert!(nvenc_br.windows(2).any(|w| w == ["-bufsize", "8000k"]));

        let vaapi = build_ffmpeg_h264_args_for_backend(LinuxH264Backend::Vaapi, with_br);
        let dev_pos = vaapi
            .iter()
            .position(|a| a == "-vaapi_device")
            .expect("vaapi_device flag");
        let in_pos = vaapi.iter().position(|a| a == "-i").expect("input flag");
        assert!(dev_pos < in_pos, "-vaapi_device must precede -i");
        assert!(
            vaapi[dev_pos + 1].starts_with("/dev/dri/renderD"),
            "unexpected vaapi render device: {}",
            vaapi[dev_pos + 1]
        );
        assert_eq!(
            select_vaapi_render_device_from_entries(&[
                ("renderD128", "0x10de"),
                ("renderD129", "0x8086"),
            ]),
            "/dev/dri/renderD129"
        );
        assert_eq!(
            select_vaapi_render_device_from_entries(&[]),
            "/dev/dri/renderD128"
        );
        assert!(
            vaapi
                .windows(2)
                .any(|w| w == ["-vf", "format=nv12,hwupload"])
        );
        assert!(vaapi.windows(2).any(|w| w == ["-c:v", "h264_vaapi"]));
        assert!(vaapi.windows(2).any(|w| w == ["-b:v", "4000k"]));
        assert!(vaapi.windows(2).any(|w| w == ["-bufsize", "8000k"]));

        let qsv = build_ffmpeg_h264_args_for_backend(LinuxH264Backend::Qsv, base);
        assert!(qsv.windows(2).any(|w| w == ["-c:v", "h264_qsv"]));
        assert!(qsv.windows(2).any(|w| w == ["-preset", "veryfast"]));
        assert!(qsv.windows(2).any(|w| w == ["-g", "30"]));
        assert!(qsv.windows(2).any(|w| w == ["-bf", "0"]));
        assert!(!qsv.iter().any(|a| a == "-b:v"));

        let qsv_br = build_ffmpeg_h264_args_for_backend(LinuxH264Backend::Qsv, with_br);
        assert!(qsv_br.windows(2).any(|w| w == ["-b:v", "4000k"]));
        assert!(qsv_br.windows(2).any(|w| w == ["-maxrate", "4000k"]));
        assert!(qsv_br.windows(2).any(|w| w == ["-bufsize", "8000k"]));

        let sw_br = build_ffmpeg_h264_args_for_backend(LinuxH264Backend::Libx264, with_br);
        assert!(sw_br.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(sw_br.windows(2).any(|w| w == ["-preset", "ultrafast"]));
        assert!(sw_br.windows(2).any(|w| w == ["-tune", "zerolatency"]));
        assert!(sw_br.windows(2).any(|w| w == ["-b:v", "4000k"]));
        assert!(sw_br.windows(2).any(|w| w == ["-maxrate", "4000k"]));
        assert!(sw_br.windows(2).any(|w| w == ["-bufsize", "8000k"]));
    }

    #[test]
    fn hw_on_without_hardware_encoders_returns_capability_unavailable() {
        let sw_only = LinuxMediaProbe {
            has_ffmpeg: true,
            ..LinuxMediaProbe::default()
        };
        let err = open_h264_encoder_with_options_and_probe(
            sw_only,
            "linux-sw-box",
            VideoEncodeOptions {
                width: 1280,
                height: 720,
                fps: 30,
                bitrate_kbps: Some(2500),
                hw: HardwareAccel::On,
            },
        )
        .err()
        .expect("hw=on must fail honestly without GPU H.264 encoders");
        match err {
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                ..
            } => {
                assert_eq!(namespace, "media.codec.h264");
                assert_eq!(host, "linux-sw-box");
                assert!(reason.contains("hw=on"));
                assert!(reason.contains("h264_nvenc"));
                assert!(reason.contains("h264_vaapi"));
                assert!(reason.contains("h264_qsv"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }
    }

    #[test]
    fn parse_ffprobe_media_streams_fixtures() {
        // MKV with H.264 1920x1080@30 + Opus 48kHz stereo
        let mkv = "\
codec_type=video
width=1920
height=1080
r_frame_rate=30/1
avg_frame_rate=30/1
codec_type=audio
sample_rate=48000
channels=2
";
        let p_mkv = parse_ffprobe_media_streams(mkv);
        assert!(p_mkv.has_video);
        assert!(p_mkv.has_audio);
        assert_eq!(p_mkv.width, Some(1920));
        assert_eq!(p_mkv.height, Some(1080));
        assert_eq!(p_mkv.fps, Some(30.0));
        assert_eq!(p_mkv.sample_rate_hz, Some(48_000));
        assert_eq!(p_mkv.channels, Some(2));
        assert_eq!(p_mkv.backend, "linux/ffprobe");

        // Audio-only FLAC 44.1kHz stereo
        let flac = "\
codec_type=audio
sample_rate=44100
channels=2
";
        let p_flac = parse_ffprobe_media_streams(flac);
        assert!(!p_flac.has_video);
        assert!(p_flac.has_audio);
        assert_eq!(p_flac.width, None);
        assert_eq!(p_flac.height, None);
        assert_eq!(p_flac.fps, None);
        assert_eq!(p_flac.sample_rate_hz, Some(44_100));
        assert_eq!(p_flac.channels, Some(2));

        // Video-only MP4 with avg_frame_rate=0/0 falling back to r_frame_rate=60000/1001
        let mp4 = "\
[STREAM]
codec_type=video
width=1280
height=720
r_frame_rate=60000/1001
avg_frame_rate=0/0
[/STREAM]
";
        let p_mp4 = parse_ffprobe_media_streams(mp4);
        assert!(p_mp4.has_video);
        assert!(!p_mp4.has_audio);
        assert_eq!(p_mp4.width, Some(1280));
        assert_eq!(p_mp4.height, Some(720));
        let fps = p_mp4.fps.expect("fps parsed");
        assert!((fps - 59.94).abs() < 0.05, "unexpected fps {fps}");
        assert_eq!(p_mp4.sample_rate_hz, None);
        assert_eq!(p_mp4.channels, None);
    }

    #[test]
    fn parse_ffmpeg_probe_stderr_fixture() {
        let stderr = "\
Input #0, matroska,webm, from '/tmp/clip.mkv':
  Duration: 00:00:10.00, start: 0.000000, bitrate: 2400 kb/s
  Stream #0:0(eng): Video: h264 (High), yuv420p(progressive), 1920x1080 [SAR 1:1 DAR 16:9], 30 fps, 30 tbr, 1k tbn
  Stream #0:1(eng): Audio: opus, 48000 Hz, stereo, fltp
";
        let p = parse_ffmpeg_probe_stderr(stderr);
        assert!(p.has_video);
        assert!(p.has_audio);
        assert_eq!(p.width, Some(1920));
        assert_eq!(p.height, Some(1080));
        assert_eq!(p.fps, Some(30.0));
        assert_eq!(p.sample_rate_hz, Some(48_000));
        assert_eq!(p.channels, Some(2));
        assert_eq!(p.backend, "linux/ffmpeg-probe");
    }

    #[test]
    fn build_ffmpeg_media_video_and_audio_args_finite_and_looping() {
        assert_eq!(compute_media_output_dims(1920, 1080, Some(640)), (640, 360));
        assert_eq!(
            compute_media_output_dims(1919, 1079, None),
            (1920, 1080)
        );
        assert_eq!(
            compute_media_output_dims(640, 360, Some(1280)),
            (640, 360)
        );

        let vid_finite = build_ffmpeg_media_video_args("/tmp/demo.mkv", 640, 360, false);
        assert_eq!(
            vid_finite,
            vec![
                "-loglevel",
                "error",
                "-i",
                "/tmp/demo.mkv",
                "-an",
                "-vf",
                "scale=640:360",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ]
        );

        let vid_loop = build_ffmpeg_media_video_args("/tmp/demo.mkv", 639, 359, true);
        assert_eq!(
            vid_loop,
            vec![
                "-loglevel",
                "error",
                "-stream_loop",
                "-1",
                "-i",
                "/tmp/demo.mkv",
                "-an",
                "-vf",
                "scale=640:360",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ]
        );

        let aud_finite = build_ffmpeg_media_audio_args("/tmp/demo.mkv", false);
        assert_eq!(
            aud_finite,
            vec![
                "-loglevel",
                "error",
                "-i",
                "/tmp/demo.mkv",
                "-vn",
                "-f",
                "f32le",
                "-ac",
                "2",
                "-ar",
                "48000",
                "pipe:1",
            ]
        );

        let aud_loop = build_ffmpeg_media_audio_args("/tmp/track.flac", true);
        assert_eq!(
            aud_loop,
            vec![
                "-loglevel",
                "error",
                "-stream_loop",
                "-1",
                "-i",
                "/tmp/track.flac",
                "-vn",
                "-f",
                "f32le",
                "-ac",
                "2",
                "-ar",
                "48000",
                "pipe:1",
            ]
        );
    }

    #[test]
    fn in_process_wav_probe_and_reader_work_without_ffmpeg_or_ffprobe() {
        let none = LinuxMediaProbe::default();
        // Build a minimal 48 kHz stereo PCM16 WAV with 4 frames of non-zero samples.
        let sample_rate: u32 = 48_000;
        let channels: u16 = 2;
        let bits_per_sample: u16 = 16;
        let pcm_samples: [i16; 8] = [16384, -16384, 8192, -8192, 4096, -4096, 0, 0];
        let data_bytes: Vec<u8> = pcm_samples
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let data_len = data_bytes.len() as u32;
        let riff_len = 36 + data_len;
        let byte_rate = sample_rate * u32::from(channels) * u32::from(bits_per_sample / 8);
        let block_align = channels * (bits_per_sample / 8);

        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_len.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&bits_per_sample.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&data_bytes);

        let uniq = format!(
            "s2_linux_media_test_{}_{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let path = std::env::temp_dir().join(&uniq);
        fs::write(&path, &wav).expect("write temp wav");
        let path_str = path.to_str().expect("utf8 temp path");

        let probed = probe_media_file_with_probe(none, "alpine-minimal", path_str)
            .expect("probe wav in-process without ffmpeg/ffprobe");
        assert!(!probed.has_video);
        assert!(probed.has_audio);
        assert_eq!(probed.sample_rate_hz, Some(48_000));
        assert_eq!(probed.channels, Some(2));
        assert_eq!(probed.backend, "rust/wav-reader");

        let mut reader = open_media_file_with_probe(
            none,
            "alpine-minimal",
            MediaFileOpenOptions {
                path: path_str.to_owned(),
                want_video: false,
                want_audio: true,
                target_width: None,
                color_mode: DisplayColorMode::default(),
                loop_media: false,
            },
        )
        .expect("open wav in-process without ffmpeg/ffprobe");

        let mut total_samples = 0usize;
        loop {
            match reader.next_packet().expect("read wav packet") {
                MediaFilePacket::AudioChunk(chunk) => {
                    assert_eq!(chunk.sample_rate_hz, 48_000);
                    assert_eq!(chunk.native_channels, 2);
                    total_samples += chunk.samples.len();
                }
                MediaFilePacket::EndOfStream => break,
                MediaFilePacket::VideoFrame { .. } => panic!("WAV must not emit video frames"),
            }
        }
        let _ = fs::remove_file(&path);
        assert_eq!(total_samples, pcm_samples.len());

        // Non-WAV container cleanly reports CapabilityUnavailable when ffmpeg/ffprobe are absent.
        let mkv_err = probe_media_file_with_probe(none, "alpine-minimal", "/tmp/movie.mkv")
            .unwrap_err();
        match mkv_err {
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                ..
            } => {
                assert_eq!(namespace, "system.file.read");
                assert_eq!(host, "alpine-minimal");
                assert!(reason.contains(".wav"));
                assert!(reason.contains("ffmpeg"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }
    }

    #[test]
    fn strip_adts_frames_single_7_byte_header() {
        let payload = vec![0x21, 0x42, 0x63, 0x84, 0xA5];
        let mut buf = build_adts_packet(&payload, false);
        let frames = strip_adts_frames(&mut buf);
        assert_eq!(frames, vec![payload]);
        assert!(buf.is_empty());
    }

    #[test]
    fn strip_adts_frames_multi_frame_back_to_back() {
        let p1 = vec![0x11, 0x22, 0x33];
        let p2 = vec![0x44, 0x55, 0x66, 0x77, 0x88];
        let p3 = vec![0x99];
        let mut buf = Vec::new();
        buf.extend_from_slice(&build_adts_packet(&p1, false));
        buf.extend_from_slice(&build_adts_packet(&p2, false));
        buf.extend_from_slice(&build_adts_packet(&p3, false));

        let frames = strip_adts_frames(&mut buf);
        assert_eq!(frames, vec![p1, p2, p3]);
        assert!(buf.is_empty());
    }

    #[test]
    fn strip_adts_frames_preserves_partial_trailing_frame_until_complete() {
        let p1 = vec![0xAA, 0xBB, 0xCC, 0xDD];
        let p2 = vec![0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
        let pkt2 = build_adts_packet(&p2, false);
        let split_at = 9; // partial header+payload of pkt2

        let mut buf = build_adts_packet(&p1, false);
        buf.extend_from_slice(&pkt2[..split_at]);

        let first_pass = strip_adts_frames(&mut buf);
        assert_eq!(first_pass, vec![p1]);
        assert_eq!(buf, pkt2[..split_at]);

        buf.extend_from_slice(&pkt2[split_at..]);
        let second_pass = strip_adts_frames(&mut buf);
        assert_eq!(second_pass, vec![p2]);
        assert!(buf.is_empty());
    }

    #[test]
    fn strip_adts_frames_crc_present_9_byte_header() {
        let payload = vec![0xCA, 0xFE, 0xBA, 0xBE];
        let mut buf = build_adts_packet(&payload, true);
        assert_eq!(buf.len(), 9 + payload.len());

        let frames = strip_adts_frames(&mut buf);
        assert_eq!(frames, vec![payload]);
        assert!(buf.is_empty());
    }

    #[test]
    fn strip_adts_frames_resyncs_past_garbage_and_retains_lone_sync_byte() {
        let payload = vec![0x01, 0x02, 0x03];
        // Leading garbage + false syncword with frame_len=0 + valid frame + trailing 0xFF
        let mut buf = vec![0x00, 0x55, 0xFF, 0xF1, 0x00, 0x00, 0x00, 0x00, 0x00];
        buf.extend_from_slice(&build_adts_packet(&payload, false));
        buf.push(0xFF);

        let frames = strip_adts_frames(&mut buf);
        assert_eq!(frames, vec![payload]);
        assert_eq!(buf, vec![0xFF]);
    }

    #[test]
    fn command_builders_decode_image_args() {
        assert_eq!(
            build_ffmpeg_decode_image_args("/tmp/photo.jpg"),
            vec![
                "-loglevel",
                "error",
                "-i",
                "/tmp/photo.jpg",
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-vcodec",
                "ppm",
                "pipe:1",
            ]
        );
        assert_eq!(
            build_convert_decode_image_args("/tmp/photo.png"),
            vec!["/tmp/photo.png", "ppm:-"]
        );
    }

    #[test]
    fn command_builders_h264_aac_mp3_args() {
        // Odd dimensions align upward to even; fps=0 clamps to 1.
        let h264 = build_ffmpeg_h264_args(1279, 719, 0);
        assert_eq!(
            h264,
            vec![
                "-loglevel",
                "error",
                "-fflags",
                "+nobuffer",
                "-flags",
                "low_delay",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-s",
                "1280x720",
                "-r",
                "15",
                "-i",
                "pipe:0",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-profile:v",
                "main",
                "-pix_fmt",
                "yuv420p",
                "-g",
                "1",
                "-bf",
                "0",
                "-flush_packets",
                "1",
                "-f",
                "h264",
                "pipe:1",
            ]
        );

        let aac = build_ffmpeg_aac_args(48_000, 2);
        assert_eq!(
            aac,
            vec![
                "-loglevel",
                "error",
                "-fflags",
                "+nobuffer",
                "-flags",
                "low_delay",
                "-f",
                "s16le",
                "-ar",
                "48000",
                "-ac",
                "2",
                "-i",
                "pipe:0",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                "-f",
                "adts",
                "pipe:1",
            ]
        );

        let mp3 = build_ffmpeg_mp3_args(44_100, 2);
        assert_eq!(
            mp3,
            vec![
                "-loglevel",
                "error",
                "-fflags",
                "+nobuffer",
                "-flags",
                "low_delay",
                "-f",
                "s16le",
                "-ar",
                "44100",
                "-ac",
                "2",
                "-i",
                "pipe:0",
                "-c:a",
                "libmp3lame",
                "-b:a",
                "192k",
                "-f",
                "mp3",
                "pipe:1",
            ]
        );
    }

    #[test]
    fn capability_unavailable_fallbacks_when_tools_absent() {
        let none = LinuxMediaProbe::default();

        let img_err = decode_image_file_with_probe(none, "stone-01", "/tmp/pic.jpg").unwrap_err();
        match img_err {
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                ..
            } => {
                assert_eq!(namespace, "system.file.read");
                assert_eq!(host, "stone-01");
                assert!(reason.contains("ffmpeg"));
                assert!(reason.contains("imagemagick"));
                assert!(reason.contains(".png"));
                assert!(reason.contains(".ppm"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        let h264_err = open_h264_encoder_with_probe(none, "stone-01", 1280, 720, 30)
            .err()
            .expect("h264 should fail without ffmpeg");
        match h264_err {
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                siblings,
            } => {
                assert_eq!(namespace, "media.codec.h264");
                assert_eq!(host, "stone-01");
                assert!(reason.contains("ffmpeg"));
                assert!(reason.contains("as mjpeg"));
                assert!(siblings.iter().any(|s| s == "multipart/x-mixed-replace"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        let aac_err = open_aac_encoder_with_probe(none, "stone-01", 48_000, 2)
            .err()
            .expect("aac should fail without ffmpeg");
        match aac_err {
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                siblings,
            } => {
                assert_eq!(namespace, "media.codec.aac");
                assert_eq!(host, "stone-01");
                assert!(reason.contains("ffmpeg"));
                assert!(reason.contains("as wav"));
                assert!(siblings.iter().any(|s| s == "audio/wav"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }

        let mp3_err = open_mp3_encoder_with_probe(none, "stone-01", 48_000, 2)
            .err()
            .expect("mp3 should fail without ffmpeg");
        match mp3_err {
            S2Error::CapabilityUnavailable {
                namespace,
                host,
                reason,
                siblings,
            } => {
                assert_eq!(namespace, "media.codec.mp3");
                assert_eq!(host, "stone-01");
                assert!(reason.contains("ffmpeg"));
                assert!(reason.contains("as wav"));
                assert!(siblings.iter().any(|s| s == "audio/wav"));
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }
    }

    #[test]
    fn decode_ppm_p6_works_in_process_without_ffmpeg_or_convert() {
        let none = LinuxMediaProbe::default();
        let mut ppm = b"P6\n2 1\n255\n".to_vec();
        ppm.extend_from_slice(&[255, 0, 0, 0, 255, 0]);

        let uniq = format!(
            "s2_linux_media_test_{}_{}.ppm",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let path = std::env::temp_dir().join(&uniq);
        fs::write(&path, &ppm).expect("write temp ppm");

        let decoded = decode_image_file_with_probe(
            none,
            "stone-01",
            path.to_str().expect("utf8 temp path"),
        )
        .expect("decode ppm in-process");
        let _ = fs::remove_file(&path);

        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 1);
        assert_eq!(decoded.rgb, vec![255, 0, 0, 0, 255, 0]);
    }

    #[test]
    fn decode_png_works_in_process_without_ffmpeg_or_convert() {
        let none = LinuxMediaProbe::default();
        let rgb = vec![
            255, 0, 0, 0, 255, 0, 0, 0, 255, // row 0
            10, 20, 30, 40, 50, 60, 200, 210, 220, // row 1
        ];
        let png = s2_engine::display::encode_png_deflate_rgb(3, 2, &rgb);

        let uniq = format!(
            "s2_linux_media_test_{}_{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let path = std::env::temp_dir().join(&uniq);
        fs::write(&path, &png).expect("write temp png");

        let decoded = decode_image_file_with_probe(
            none,
            "alpine-kde",
            path.to_str().expect("utf8 temp path"),
        )
        .expect("decode png in-process without ffmpeg/convert");
        let _ = fs::remove_file(&path);

        assert_eq!(decoded.monitor_id, uniq);
        assert_eq!(decoded.width, 3);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.native_width, 3);
        assert_eq!(decoded.native_height, 2);
        assert_eq!(decoded.rgb, rgb);
    }

    #[test]
    fn extract_h264_chunk_populates_sps_pps_and_builds_avcc() {
        // Synthetic Annex-B stream: SPS (type 7) + PPS (type 8) + IDR slice (type 5)
        let mut annex_b = Vec::new();
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x4D, 0x40, 0x1E]);
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80]);
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21]);

        assert!(has_h264_vcl_nal(&annex_b));

        let mut sps = Vec::new();
        let mut pps = Vec::new();
        let chunk = extract_h264_chunk(&annex_b, &mut sps, &mut pps, 3_000)
            .expect("should produce AVCC chunk");

        assert_eq!(sps, vec![0x67, 0x4D, 0x40, 0x1E]);
        assert_eq!(pps, vec![0x68, 0xEE, 0x3C, 0x80]);
        assert!(chunk.is_keyframe);
        assert_eq!(chunk.duration_90k, 3_000);
        assert_eq!(chunk.avcc, vec![0, 0, 0, 4, 0x65, 0x88, 0x84, 0x21]);
    }

    #[test]
    fn fit_rgb24_to_dims_zero_copy_and_odd_padding() {
        let exact = vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
        let borrowed = fit_rgb24_to_dims(&exact, 2, 2, 2, 2).expect("exact match");
        assert!(matches!(borrowed, Cow::Borrowed(_)));
        assert_eq!(borrowed.as_ref(), exact.as_slice());

        let single_px = vec![1, 2, 3];
        let padded = fit_rgb24_to_dims(&single_px, 1, 1, 2, 2).expect("odd pad");
        assert!(matches!(padded, Cow::Owned(_)));
        assert_eq!(
            padded.as_ref(),
            &[1, 2, 3, 1, 2, 3, 1, 2, 3, 1, 2, 3]
        );
    }
}
