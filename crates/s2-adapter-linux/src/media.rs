//! Linux media codec capability ladder, image file decoder (`ppm`/`png` in-process, `ffmpeg`,
//! ImageMagick `convert`), and streaming `ffmpeg` subprocess encoders for H.264, AAC-LC, and MP3.

use crate::desktop::parse_ppm_p6;
use crate::namespaces::{command_in_path, run_cmd_capture_bounded};
use s2_engine::fmp4::{
    AacTrackConfig, H264TrackConfig, aac_lc_audio_specific_config, align_even_dims,
    annex_b_to_avcc, extract_sps_pps, f32_pcm_to_i16le_bytes, split_annex_b_nals,
};
use s2_engine::pipeline::{decode_ppm_p6_file, normalize_file_path};
use s2_engine::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, RawDisplayImage, S2Error,
    VideoEncoderSession,
};
use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const IMAGE_DECODE_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound for decoded PPM P6 stdout (128 MiB handles up to 8K RGB24 frames cleanly).
const MAX_DECODED_IMAGE_BYTES: usize = 128 * 1024 * 1024;
const PIPE_READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_STDERR_CAPTURE_BYTES: usize = 64 * 1024;
const H264_FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const H264_NEXT_FRAME_TIMEOUT: Duration = Duration::from_millis(500);
const H264_COALESCE_WINDOW: Duration = Duration::from_millis(2);
const H264_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
const AUDIO_DRAIN_WAIT: Duration = Duration::from_millis(5);
const AAC_FRAME_SAMPLES: u32 = 1024;
const MP3_FRAME_SAMPLES: u32 = 1152;

// ============================================================================
// CACHED CODEC PROBE & ADVERTISED CODEC LADDER
// ============================================================================

/// Cached `PATH` availability of external Linux media tools (`ffmpeg`, ImageMagick `convert`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxMediaProbe {
    pub has_ffmpeg: bool,
    pub has_convert: bool,
}

/// Performs a one-time `PATH` lookup for supported Linux media tools (`ffmpeg`, `convert`).
pub fn probe_linux_media() -> LinuxMediaProbe {
    LinuxMediaProbe {
        has_ffmpeg: command_in_path("ffmpeg"),
        has_convert: command_in_path("convert"),
    }
}

/// Builds the ordered list of advertised Linux audio/video codecs and muxers from tool availability.
///
/// Always appends the guaranteed zero-dependency pure-Rust muxer/encoders (`rust/fmp4-muxer`, `rust/wav`).
pub fn build_linux_media_codecs(has_ffmpeg: bool, has_convert: bool) -> Vec<String> {
    let mut codecs = Vec::with_capacity(7);
    if has_ffmpeg {
        codecs.push("linux/ffmpeg-h264".to_owned());
        codecs.push("linux/ffmpeg-aac".to_owned());
        codecs.push("linux/ffmpeg-mp3".to_owned());
        codecs.push("linux/ffmpeg-decode".to_owned());
    }
    if has_convert {
        codecs.push("linux/imagemagick-decode".to_owned());
    }
    codecs.push("rust/fmp4-muxer".to_owned());
    codecs.push("rust/wav".to_owned());
    codecs
}

/// Returns the cached list of audio/video media codecs available on this Linux host.
pub fn media_codecs(cache: &OnceLock<LinuxMediaProbe>) -> Vec<String> {
    let probe = *cache.get_or_init(probe_linux_media);
    build_linux_media_codecs(probe.has_ffmpeg, probe.has_convert)
}

// ============================================================================
// PURE COMMAND ARGUMENT BUILDERS
// ============================================================================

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

/// Builds `ffmpeg` CLI arguments for low-latency streaming RGB24 -> Annex-B H.264 encoding.
pub fn build_ffmpeg_h264_args(width: u32, height: u32, fps: u32) -> Vec<String> {
    let (w, h) = align_even_dims(width.max(2), height.max(2));
    let gop = fps.max(1);
    // Keep rawvideo demuxer rate >= 15 so ffmpeg never stalls stream-probing low-FPS VFR inputs;
    // actual per-sample VFR durations are stamped by `Fmp4Muxer`.
    let pipe_fps = gop.max(15);
    vec![
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-fflags".to_owned(),
        "+nobuffer".to_owned(),
        "-flags".to_owned(),
        "low_delay".to_owned(),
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
        "-flush_packets".to_owned(),
        "1".to_owned(),
        "-f".to_owned(),
        "h264".to_owned(),
        "pipe:1".to_owned(),
    ]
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

/// Streaming Linux H.264 encoder backed by a persistent `ffmpeg` (`libx264`) subprocess.
///
/// Uses a background stdout reader thread pushing Annex-B chunks over an `mpsc` channel
/// so `stdin`/`stdout` pipes never deadlock. Extracts real `(sps, pps)` from the first
/// emitted Annex-B access unit and converts each frame to AVCC via [`annex_b_to_avcc`].
pub struct FfmpegH264Encoder {
    proc: FfmpegPipeProcess,
    width: u32,
    height: u32,
    sps: Vec<u8>,
    pps: Vec<u8>,
    frames_written: u64,
}

impl FfmpegH264Encoder {
    /// Spawns a live streaming `ffmpeg` H.264 (`libx264`, Main profile, zerolatency) session.
    pub fn open(width: u32, height: u32, fps: u32) -> Result<Self, S2Error> {
        if width == 0 || height == 0 {
            return Err(S2Error::Adapter(format!(
                "H.264 encoder requires non-zero dimensions, got {width}x{height}"
            )));
        }
        let (even_w, even_h) = align_even_dims(width.max(2), height.max(2));
        let args = build_ffmpeg_h264_args(even_w, even_h, fps.max(1));
        let proc = FfmpegPipeProcess::spawn("linux/ffmpeg-h264", &args)?;
        let mut enc = Self {
            proc,
            width: even_w,
            height: even_h,
            sps: Vec::new(),
            pps: Vec::new(),
            frames_written: 0,
        };
        // Bootstrap up to 3 black frames so `ffmpeg`'s rawvideo demuxer primes and emits
        // real H.264 SPS & PPS parameter sets before `Fmp4Muxer::init_segment()` is called.
        let black = vec![0u8; (even_w as usize) * (even_h as usize) * 3];
        for _ in 0..3 {
            let _ = enc.encode_rgb(&black, even_w, even_h, 3_000, true)?;
            if enc.sps.len() >= 4 && !enc.pps.is_empty() {
                break;
            }
        }
        if enc.sps.len() < 4 || enc.pps.is_empty() {
            return Err(S2Error::Adapter(
                "linux/ffmpeg-h264 did not emit H.264 SPS/PPS parameter sets during bootstrap"
                    .to_owned(),
            ));
        }
        Ok(enc)
    }
}

impl VideoEncoderSession for FfmpegH264Encoder {
    fn encoder_name(&self) -> &'static str {
        "linux/ffmpeg-h264"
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
// PROBE-GATED ADAPTER ENTRYPOINTS (CRISP CapabilityUnavailable FALLBACKS)
// ============================================================================

/// Opens an H.264 encoder using an explicit [`LinuxMediaProbe`] (deterministic for unit tests).
pub fn open_h264_encoder_with_probe(
    probe: LinuxMediaProbe,
    host: &str,
    width: u32,
    height: u32,
    fps: u32,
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
    Ok(Box::new(FfmpegH264Encoder::open(width, height, fps)?))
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
        assert_eq!(
            build_linux_media_codecs(false, false),
            vec!["rust/fmp4-muxer", "rust/wav"]
        );
        assert_eq!(
            build_linux_media_codecs(true, false),
            vec![
                "linux/ffmpeg-h264",
                "linux/ffmpeg-aac",
                "linux/ffmpeg-mp3",
                "linux/ffmpeg-decode",
                "rust/fmp4-muxer",
                "rust/wav",
            ]
        );
        assert_eq!(
            build_linux_media_codecs(false, true),
            vec!["linux/imagemagick-decode", "rust/fmp4-muxer", "rust/wav"]
        );
        assert_eq!(
            build_linux_media_codecs(true, true),
            vec![
                "linux/ffmpeg-h264",
                "linux/ffmpeg-aac",
                "linux/ffmpeg-mp3",
                "linux/ffmpeg-decode",
                "linux/imagemagick-decode",
                "rust/fmp4-muxer",
                "rust/wav",
            ]
        );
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
        let none = LinuxMediaProbe {
            has_ffmpeg: false,
            has_convert: false,
        };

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
        let none = LinuxMediaProbe {
            has_ffmpeg: false,
            has_convert: false,
        };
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
        let none = LinuxMediaProbe {
            has_ffmpeg: false,
            has_convert: false,
        };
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
