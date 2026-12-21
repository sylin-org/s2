use crate::adapter::{PlatformAdapter, S2Error};
use s2_spec::{
    DisplayCaptureOptions, DisplayColorMode, DisplayCompression, DisplayPreviewFrame,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// Tightly packed 24-bit RGB display frame (`width * height * 3` bytes) captured from an adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawDisplayImage {
    pub monitor_id: String,
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
    pub rgb: Vec<u8>,
}

/// Encoded display image output returned by OS adapter hooks or pure-Rust PNG encoders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedDisplayImage {
    pub mime: String,
    pub encoder: String,
    pub bytes: Vec<u8>,
}

/// Persistent OS-native display capture session (e.g. DXGI Desktop Duplication) held open
/// across frames by [`DisplayCaptureHub`] for zero-teardown high-FPS streaming.
pub trait DisplayCaptureSession: Send {
    /// Captures the next display frame.
    /// Returning `Ok(None)` indicates the hardware compositor reported zero visual
    /// changes since the previous frame (e.g. DXGI timeout), allowing the hub to
    /// reuse the previously encoded payload with zero CPU/encode cost.
    fn capture_next(&mut self) -> Result<Option<RawDisplayImage>, S2Error>;
}

/// Downscales an RGB24 buffer to `target_w` while preserving aspect ratio via area averaging.
///
/// If `target_w >= src_w`, returns an exact copy of `(src_w, src_h, src)`.
pub fn resize_rgb_aspect(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
) -> (u32, u32, Vec<u8>) {
    if src_w == 0 || src_h == 0 || target_w == 0 {
        return (0, 0, Vec::new());
    }
    if target_w >= src_w {
        return (src_w, src_h, src.to_vec());
    }

    let dst_w = target_w;
    let dst_h = ((u64::from(target_w) * u64::from(src_h) + u64::from(src_w) / 2)
        / u64::from(src_w))
    .max(1) as u32;

    let src_w_usize = src_w as usize;
    let dst_w_usize = dst_w as usize;
    let dst_h_usize = dst_h as usize;
    let mut out = vec![0u8; dst_w_usize * dst_h_usize * 3];

    let src_w_u64 = u64::from(src_w);
    let src_h_u64 = u64::from(src_h);
    let dst_w_u64 = u64::from(dst_w);
    let dst_h_u64 = u64::from(dst_h);

    for dy in 0..dst_h_usize {
        let y0 = ((dy as u64 * src_h_u64) / dst_h_u64) as usize;
        let y1 = ((((dy as u64 + 1) * src_h_u64) / dst_h_u64)
            .max(y0 as u64 + 1)
            .min(src_h_u64)) as usize;

        let dst_row_offset = dy * dst_w_usize * 3;
        for dx in 0..dst_w_usize {
            let x0 = ((dx as u64 * src_w_u64) / dst_w_u64) as usize;
            let x1 = ((((dx as u64 + 1) * src_w_u64) / dst_w_u64)
                .max(x0 as u64 + 1)
                .min(src_w_u64)) as usize;

            let mut r_sum: u64 = 0;
            let mut g_sum: u64 = 0;
            let mut b_sum: u64 = 0;
            let mut count: u64 = 0;

            for sy in y0..y1 {
                let row_start = sy * src_w_usize * 3;
                for sx in x0..x1 {
                    let idx = row_start + sx * 3;
                    if idx + 2 < src.len() {
                        r_sum += u64::from(src[idx]);
                        g_sum += u64::from(src[idx + 1]);
                        b_sum += u64::from(src[idx + 2]);
                        count += 1;
                    }
                }
            }

            let out_idx = dst_row_offset + dx * 3;
            if count > 0 {
                let half = count / 2;
                out[out_idx] = ((r_sum + half) / count).min(255) as u8;
                out[out_idx + 1] = ((g_sum + half) / count).min(255) as u8;
                out[out_idx + 2] = ((b_sum + half) / count).min(255) as u8;
            }
        }
    }

    (dst_w, dst_h, out)
}

/// Converts tightly packed RGB24 pixels to 8-bit grayscale using BT.709 integer luma:
/// `(54 * R + 183 * G + 19 * B) >> 8`.
pub fn rgb_to_gray(rgb: &[u8]) -> Vec<u8> {
    let mut gray = Vec::with_capacity(rgb.len() / 3);
    for px in rgb.as_chunks::<3>().0 {
        let luma = (54 * u32::from(px[0]) + 183 * u32::from(px[1]) + 19 * u32::from(px[2])) >> 8;
        gray.push(luma as u8);
    }
    gray
}

// ============================================================================
// Pure-Rust RFC-2083 PNG Encoders (Stored + Fast RFC-1951 Deflate, Zero Deps)
// ============================================================================

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if c & 1 != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// Computes IEEE 802.3 CRC-32 over one or more byte slices.
pub(crate) fn crc32_slices(slices: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for slice in slices {
        for &b in *slice {
            let idx = ((crc ^ u32::from(b)) & 0xFF) as usize;
            crc = CRC32_TABLE[idx] ^ (crc >> 8);
        }
    }
    crc ^ 0xFFFF_FFFF
}

/// Computes RFC-1950 Adler-32 checksum.
fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    // Process in chunks of 5552 bytes so u32 never overflows before modulo.
    for chunk in data.chunks(5552) {
        for &b in chunk {
            s1 += u32::from(b);
            s2 += s1;
        }
        s1 %= MOD_ADLER;
        s2 %= MOD_ADLER;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    let len = data.len() as u32;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_slices(&[&chunk_type, data]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn wrap_png_idat(width: u32, height: u32, color_type: u8, idat: &[u8]) -> Vec<u8> {
    let mut png = Vec::with_capacity(8 + 25 + 12 + idat.len() + 12);
    png.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = color_type;
    ihdr[10] = 0; // compression method
    ihdr[11] = 0; // filter method
    ihdr[12] = 0; // interlace method (none)
    push_png_chunk(&mut png, *b"IHDR", &ihdr);
    push_png_chunk(&mut png, *b"IDAT", idat);
    push_png_chunk(&mut png, *b"IEND", &[]);
    png
}

fn encode_zlib_stored(raw: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65_535;
    let num_blocks = if raw.is_empty() {
        1
    } else {
        raw.len().div_ceil(MAX_BLOCK)
    };
    let mut z = Vec::with_capacity(2 + raw.len() + num_blocks * 5 + 4);
    // Valid zlib header: CMF=0x78 (deflate, 32K window), FLG=0x01 (fastest, no dict; FCHECK ok)
    z.push(0x78);
    z.push(0x01);

    if raw.is_empty() {
        z.push(0x01); // BFINAL=1, BTYPE=00 (stored)
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let end = (offset + MAX_BLOCK).min(raw.len());
            let block = &raw[offset..end];
            let is_last = end == raw.len();
            z.push(if is_last { 0x01 } else { 0x00 });
            let len = block.len() as u16;
            let nlen = !len;
            z.extend_from_slice(&len.to_le_bytes());
            z.extend_from_slice(&nlen.to_le_bytes());
            z.extend_from_slice(block);
            offset = end;
        }
    }

    z.extend_from_slice(&adler32(raw).to_be_bytes());
    z
}

fn encode_png_stored_inner(
    width: u32,
    height: u32,
    color_type: u8,
    bpp: usize,
    pixels: &[u8],
) -> Vec<u8> {
    let row_bytes = (width as usize) * bpp;
    let raw_len = (height as usize) * (1 + row_bytes);
    let mut raw = Vec::with_capacity(raw_len);

    for y in 0..(height as usize) {
        raw.push(0x00); // Filter type 0 (None)
        let start = y * row_bytes;
        let end = start + row_bytes;
        if end <= pixels.len() {
            raw.extend_from_slice(&pixels[start..end]);
        } else if start < pixels.len() {
            raw.extend_from_slice(&pixels[start..]);
            raw.resize(raw.len() + (end - pixels.len()), 0);
        } else {
            raw.resize(raw.len() + row_bytes, 0);
        }
    }

    let idat = encode_zlib_stored(&raw);
    wrap_png_idat(width, height, color_type, &idat)
}

/// Encodes an 8-bit RGB24 buffer as a standards-compliant stored-block RFC-2083 PNG (`rust/raw-png`).
pub fn encode_png_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    encode_png_stored_inner(width, height, 2, 3, rgb)
}

/// Encodes an 8-bit grayscale buffer as a standards-compliant stored-block RFC-2083 PNG (`rust/raw-png`).
pub fn encode_png_gray(width: u32, height: u32, gray: &[u8]) -> Vec<u8> {
    encode_png_stored_inner(width, height, 0, 1, gray)
}

// ============================================================================
// Pure-Rust RFC-1951 Type-1 Fixed Huffman Deflate + PNG Sub Filter (`rust/deflate-png`)
// ============================================================================

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];

const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];

const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

struct BitWriter {
    buf: Vec<u8>,
    acc: u32,
    bits: u32,
}

impl BitWriter {
    fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
            acc: 0,
            bits: 0,
        }
    }

    #[inline]
    fn write_lsb(&mut self, value: u32, count: u32) {
        debug_assert!(count <= 24);
        if count == 0 {
            return;
        }
        let mask = (1u32 << count) - 1;
        self.acc |= (value & mask) << self.bits;
        self.bits += count;
        while self.bits >= 8 {
            self.buf.push((self.acc & 0xFF) as u8);
            self.acc >>= 8;
            self.bits -= 8;
        }
    }

    #[inline]
    fn write_huffman_msb(&mut self, code: u32, count: u32) {
        // RFC 1951 §3.1.1: Huffman codes are packed MSB-first into the LSB-first bitstream.
        debug_assert!((1..=16).contains(&count));
        let rev = code.reverse_bits() >> (32 - count);
        self.write_lsb(rev, count);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.buf.push((self.acc & 0xFF) as u8);
        }
        self.buf
    }
}

#[inline]
fn emit_fixed_lit_len(bw: &mut BitWriter, sym: u16) {
    match sym {
        0..=143 => bw.write_huffman_msb(0x30 + u32::from(sym), 8),
        144..=255 => bw.write_huffman_msb(0x190 + u32::from(sym - 144), 9),
        256..=279 => bw.write_huffman_msb(u32::from(sym - 256), 7),
        280..=287 => bw.write_huffman_msb(0xC0 + u32::from(sym - 280), 8),
        _ => unreachable!("invalid RFC 1951 literal/length symbol"),
    }
}

#[inline]
fn emit_match_length(bw: &mut BitWriter, len: usize) {
    debug_assert!((3..=258).contains(&len));
    if len == 258 {
        emit_fixed_lit_len(bw, 285);
        return;
    }
    let len_u16 = len as u16;
    let idx = LEN_BASE[..28]
        .partition_point(|&base| base <= len_u16)
        .saturating_sub(1);
    emit_fixed_lit_len(bw, 257 + idx as u16);
    let extra = u32::from(LEN_EXTRA[idx]);
    if extra > 0 {
        bw.write_lsb(u32::from(len_u16 - LEN_BASE[idx]), extra);
    }
}

#[inline]
fn emit_match_distance(bw: &mut BitWriter, dist: usize) {
    debug_assert!((1..=32_768).contains(&dist));
    let dist_u16 = dist as u16;
    let idx = DIST_BASE
        .partition_point(|&base| base <= dist_u16)
        .saturating_sub(1);
    bw.write_huffman_msb(idx as u32, 5);
    let extra = u32::from(DIST_EXTRA[idx]);
    if extra > 0 {
        bw.write_lsb(u32::from(dist_u16 - DIST_BASE[idx]), extra);
    }
}

#[inline]
fn hash3(b0: u8, b1: u8, b2: u8) -> usize {
    let v = (u32::from(b0) << 10) ^ (u32::from(b1) << 5) ^ u32::from(b2);
    (v as usize) & 0x3FFF
}

/// Encodes arbitrary bytes into an RFC-1950 zlib stream using RFC-1951 Type-1 Fixed Huffman
/// Deflate with a fast 3-byte hash-table LZ77 matcher (32 KiB sliding window).
fn encode_zlib_deflate_fixed(data: &[u8]) -> Vec<u8> {
    const WINDOW_SIZE: usize = 32_768;
    const WINDOW_MASK: usize = WINDOW_SIZE - 1;
    const HASH_SIZE: usize = 1 << 14;
    const MAX_CHAIN: usize = 24;
    const MIN_MATCH: usize = 3;
    const MAX_MATCH: usize = 258;
    const GOOD_MATCH: usize = 128;

    let mut bw = BitWriter::with_capacity(data.len() / 2 + 16);
    // Final block (BFINAL=1), Fixed Huffman (BTYPE=01) -> 3 bits LSB-first: 0b011 = 3.
    bw.write_lsb(0b011, 3);

    let mut head = vec![u32::MAX; HASH_SIZE];
    let mut prev = vec![u32::MAX; WINDOW_SIZE];
    let len = data.len();
    let mut pos = 0usize;

    while pos < len {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;

        if pos + MIN_MATCH <= len {
            let h = hash3(data[pos], data[pos + 1], data[pos + 2]);
            let mut cand = head[h];
            let max_len = (len - pos).min(MAX_MATCH);
            let mut probes = 0usize;

            while cand != u32::MAX && probes < MAX_CHAIN {
                let c = cand as usize;
                if pos <= c || pos - c > WINDOW_SIZE {
                    break;
                }
                if data[c] == data[pos]
                    && data[c + 1] == data[pos + 1]
                    && data[c + 2] == data[pos + 2]
                {
                    let mut m = MIN_MATCH;
                    while m < max_len && data[c + m] == data[pos + m] {
                        m += 1;
                    }
                    if m > best_len {
                        best_len = m;
                        best_dist = pos - c;
                        if best_len == max_len || best_len >= GOOD_MATCH {
                            break;
                        }
                    }
                }
                let next_cand = prev[c & WINDOW_MASK];
                if next_cand == u32::MAX || next_cand >= cand {
                    break;
                }
                cand = next_cand;
                probes += 1;
            }

            prev[pos & WINDOW_MASK] = head[h];
            head[h] = pos as u32;
        }

        if best_len >= MIN_MATCH {
            emit_match_length(&mut bw, best_len);
            emit_match_distance(&mut bw, best_dist);

            // Index skipped interior positions so subsequent LZ77 lookups stay dense.
            let end = (pos + best_len).min(len.saturating_sub(MIN_MATCH - 1));
            let mut p = pos + 1;
            while p < end {
                let h = hash3(data[p], data[p + 1], data[p + 2]);
                prev[p & WINDOW_MASK] = head[h];
                head[h] = p as u32;
                p += 1;
            }
            pos += best_len;
        } else {
            emit_fixed_lit_len(&mut bw, u16::from(data[pos]));
            pos += 1;
        }
    }

    // End-of-block symbol (256).
    emit_fixed_lit_len(&mut bw, 256);
    let deflated = bw.finish();

    let mut z = Vec::with_capacity(2 + deflated.len() + 4);
    z.push(0x78); // CMF: Deflate, 32 KiB window
    z.push(0x01); // FLG: fastest, no preset dictionary (FCHECK valid)
    z.extend_from_slice(&deflated);
    z.extend_from_slice(&adler32(data).to_be_bytes());
    z
}

fn encode_png_deflate_inner(
    width: u32,
    height: u32,
    color_type: u8,
    bpp: usize,
    pixels: &[u8],
) -> Vec<u8> {
    let row_bytes = (width as usize) * bpp;
    let raw_len = (height as usize) * (1 + row_bytes);
    let mut filtered = Vec::with_capacity(raw_len);

    for y in 0..(height as usize) {
        filtered.push(0x01); // PNG Filter Type 1: Sub (cur[x] - cur[x - bpp])
        let row_start = y * row_bytes;
        for x in 0..row_bytes {
            let cur = pixels.get(row_start + x).copied().unwrap_or(0);
            let left = if x >= bpp {
                pixels.get(row_start + x - bpp).copied().unwrap_or(0)
            } else {
                0
            };
            filtered.push(cur.wrapping_sub(left));
        }
    }

    let idat = encode_zlib_deflate_fixed(&filtered);
    wrap_png_idat(width, height, color_type, &idat)
}

/// Encodes an 8-bit RGB24 buffer as a fast, standards-compliant Sub-filtered Fixed-Huffman
/// deflate PNG (`rust/deflate-png`, color type 2).
pub fn encode_png_deflate_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    encode_png_deflate_inner(width, height, 2, 3, rgb)
}

/// Encodes an 8-bit grayscale buffer as a fast, standards-compliant Sub-filtered Fixed-Huffman
/// deflate PNG (`rust/deflate-png`, color type 0).
pub fn encode_png_deflate_gray(width: u32, height: u32, gray: &[u8]) -> Vec<u8> {
    encode_png_deflate_inner(width, height, 0, 1, gray)
}

/// Encodes `img` through S²'s compression ladder:
/// - `DisplayCompression::None` -> `rust/raw-png` (stored-block PNG)
/// - `DisplayCompression::Lossy` or `prefer_jpeg` -> OS adapter JPEG hook -> fallback `rust/deflate-png`
/// - `DisplayCompression::Auto` | `DisplayCompression::Lossless` -> OS adapter lossless PNG hook -> fallback `rust/deflate-png`
///
/// Honors `opts.width` downscaling if `img.width > target_w`.
pub fn encode_display_with_ladder(
    adapter: &dyn PlatformAdapter,
    img: &RawDisplayImage,
    opts: DisplayCaptureOptions,
    prefer_jpeg: bool,
) -> EncodedDisplayImage {
    let owned_sized: Option<RawDisplayImage> = if let Some(target_w) = opts.width
        && img.width > target_w
    {
        let (rw, rh, buf) = resize_rgb_aspect(&img.rgb, img.width, img.height, target_w);
        Some(RawDisplayImage {
            monitor_id: img.monitor_id.clone(),
            width: rw,
            height: rh,
            native_width: img.native_width,
            native_height: img.native_height,
            rgb: buf,
        })
    } else {
        None
    };
    let sized = owned_sized.as_ref().unwrap_or(img);

    match opts.compression {
        DisplayCompression::None => {
            let bytes = match opts.mode {
                DisplayColorMode::Gray => {
                    let gray = rgb_to_gray(&sized.rgb);
                    encode_png_gray(sized.width, sized.height, &gray)
                }
                DisplayColorMode::Rgb => encode_png_rgb(sized.width, sized.height, &sized.rgb),
            };
            EncodedDisplayImage {
                mime: "image/png".to_owned(),
                encoder: "rust/raw-png".to_owned(),
                bytes,
            }
        }
        DisplayCompression::Lossy => {
            if let Some(encoded) = adapter.encode_display_image(sized, opts, true) {
                return encoded;
            }
            encode_rust_deflate_png(sized, opts.mode)
        }
        DisplayCompression::Auto | DisplayCompression::Lossless => {
            let ask_jpeg = opts.compression == DisplayCompression::Auto && prefer_jpeg;
            if let Some(encoded) = adapter.encode_display_image(sized, opts, ask_jpeg) {
                return encoded;
            }
            encode_rust_deflate_png(sized, opts.mode)
        }
    }
}

fn encode_rust_deflate_png(img: &RawDisplayImage, mode: DisplayColorMode) -> EncodedDisplayImage {
    let bytes = match mode {
        DisplayColorMode::Gray => {
            let gray = rgb_to_gray(&img.rgb);
            encode_png_deflate_gray(img.width, img.height, &gray)
        }
        DisplayColorMode::Rgb => encode_png_deflate_rgb(img.width, img.height, &img.rgb),
    };
    EncodedDisplayImage {
        mime: "image/png".to_owned(),
        encoder: "rust/deflate-png".to_owned(),
        bytes,
    }
}

// ============================================================================
// Pure-Rust RFC-4648 Base64 Encoder (Zero Dependencies)
// ============================================================================

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes arbitrary bytes into standard RFC-4648 Base64 with `=` padding.
pub fn encode_base64(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let out_len = bytes.len().div_ceil(3) * 4;
    let mut out = String::with_capacity(out_len);

    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(B64_ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }

    out
}

// ============================================================================
// Stateful Screen Motion & Ambilight Physics Tracker + Zero-Base64 Stream Packet
// ============================================================================

/// Broadcast packet carrying both scalar display physics metadata and raw encoded image bytes
/// so `multipart/x-mixed-replace` and binary streams skip Base64 encoding completely.
#[derive(Clone, Debug)]
pub struct DisplayStreamPacket {
    pub frame: DisplayPreviewFrame,
    pub raw_bytes: Arc<Vec<u8>>,
}

impl DisplayStreamPacket {
    /// Returns a [`DisplayPreviewFrame`] with `data_b64` populated on demand (lazy Base64).
    pub fn frame_with_b64(&self) -> DisplayPreviewFrame {
        let mut frame = self.frame.clone();
        if frame.data_b64.is_empty() && !self.raw_bytes.is_empty() {
            frame.data_b64 = encode_base64(&self.raw_bytes);
        }
        frame
    }
}

/// Tracks consecutive display frames to compute motion, changed pixel percentage,
/// scene luma, dominant ambilight color, and encoded image previews.
#[derive(Clone, Debug, Default)]
pub struct ScreenPhysicsTracker {
    prev_gray: Option<(u32, u32, Vec<u8>)>,
}

impl ScreenPhysicsTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Processes a raw display image into a [`DisplayPreviewFrame`] and raw PNG bytes using
    /// pure-Rust encoding (`rust/deflate-png` by default, `rust/raw-png` for `Compression::None`).
    pub fn process(
        &mut self,
        img: &RawDisplayImage,
        opts: DisplayCaptureOptions,
        ts_ms: u64,
    ) -> (DisplayPreviewFrame, Vec<u8>) {
        let (sized, gray, luma, dominant_color, motion, changed_pct) =
            self.compute_physics(img, opts);

        let encoded = match opts.compression {
            DisplayCompression::None => {
                let bytes = match opts.mode {
                    DisplayColorMode::Gray => encode_png_gray(sized.width, sized.height, &gray),
                    DisplayColorMode::Rgb => encode_png_rgb(sized.width, sized.height, &sized.rgb),
                };
                EncodedDisplayImage {
                    mime: "image/png".to_owned(),
                    encoder: "rust/raw-png".to_owned(),
                    bytes,
                }
            }
            DisplayCompression::Auto | DisplayCompression::Lossless | DisplayCompression::Lossy => {
                let bytes = match opts.mode {
                    DisplayColorMode::Gray => {
                        encode_png_deflate_gray(sized.width, sized.height, &gray)
                    }
                    DisplayColorMode::Rgb => {
                        encode_png_deflate_rgb(sized.width, sized.height, &sized.rgb)
                    }
                };
                EncodedDisplayImage {
                    mime: "image/png".to_owned(),
                    encoder: "rust/deflate-png".to_owned(),
                    bytes,
                }
            }
        };

        self.prev_gray = Some((sized.width, sized.height, gray));

        let data_b64 = encode_base64(&encoded.bytes);
        let frame = DisplayPreviewFrame {
            monitor_id: sized.monitor_id,
            ts_ms,
            width: sized.width,
            height: sized.height,
            native_width: sized.native_width,
            native_height: sized.native_height,
            mode: opts.mode.as_str().to_owned(),
            mime: encoded.mime,
            encoder: encoded.encoder,
            bytes: encoded.bytes.len() as u64,
            motion,
            changed_pct,
            luma,
            dominant_color,
            data_b64,
        };

        (frame, encoded.bytes)
    }

    /// Processes a raw display image through `adapter`'s full compression ladder into a
    /// [`DisplayStreamPacket`]. When `populate_b64` is `false`, `frame.data_b64` is left empty
    /// so multipart/binary subscribers pay **zero** Base64 overhead.
    pub fn process_encoded(
        &mut self,
        adapter: &dyn PlatformAdapter,
        img: &RawDisplayImage,
        opts: DisplayCaptureOptions,
        prefer_jpeg: bool,
        ts_ms: u64,
        populate_b64: bool,
    ) -> DisplayStreamPacket {
        let (sized, gray, luma, dominant_color, motion, changed_pct) =
            self.compute_physics(img, opts);

        // `sized` is already downscaled; clear `width` so ladder does not double-resize.
        let encode_opts = DisplayCaptureOptions {
            width: None,
            mode: opts.mode,
            compression: opts.compression,
        };
        let encoded = encode_display_with_ladder(adapter, &sized, encode_opts, prefer_jpeg);
        self.prev_gray = Some((sized.width, sized.height, gray));

        let data_b64 = if populate_b64 {
            encode_base64(&encoded.bytes)
        } else {
            String::new()
        };

        let frame = DisplayPreviewFrame {
            monitor_id: sized.monitor_id,
            ts_ms,
            width: sized.width,
            height: sized.height,
            native_width: sized.native_width,
            native_height: sized.native_height,
            mode: opts.mode.as_str().to_owned(),
            mime: encoded.mime,
            encoder: encoded.encoder,
            bytes: encoded.bytes.len() as u64,
            motion,
            changed_pct,
            luma,
            dominant_color,
            data_b64,
        };

        DisplayStreamPacket {
            frame,
            raw_bytes: Arc::new(encoded.bytes),
        }
    }

    fn compute_physics(
        &self,
        img: &RawDisplayImage,
        opts: DisplayCaptureOptions,
    ) -> (RawDisplayImage, Vec<u8>, f64, String, f64, f64) {
        let sized = if let Some(target_w) = opts.width
            && img.width > target_w
        {
            let (rw, rh, buf) = resize_rgb_aspect(&img.rgb, img.width, img.height, target_w);
            RawDisplayImage {
                monitor_id: img.monitor_id.clone(),
                width: rw,
                height: rh,
                native_width: img.native_width,
                native_height: img.native_height,
                rgb: buf,
            }
        } else {
            img.clone()
        };

        let gray = rgb_to_gray(&sized.rgb);

        // Average scene luma (0.0..=1.0, rounded to 3 decimals)
        let luma = if gray.is_empty() {
            0.0
        } else {
            let sum: u64 = gray.iter().map(|&v| u64::from(v)).sum();
            let mean = (sum as f64) / ((gray.len() as f64) * 255.0);
            (mean * 1000.0).round() / 1000.0
        };

        // Dominant average RGB color (#rrggbb)
        let dominant_color = {
            let mut r_sum: u64 = 0;
            let mut g_sum: u64 = 0;
            let mut b_sum: u64 = 0;
            let mut count: u64 = 0;
            for px in sized.rgb.as_chunks::<3>().0 {
                r_sum += u64::from(px[0]);
                g_sum += u64::from(px[1]);
                b_sum += u64::from(px[2]);
                count += 1;
            }
            if count == 0 {
                "#000000".to_owned()
            } else {
                let half = count / 2;
                let r = ((r_sum + half) / count).min(255) as u8;
                let g = ((g_sum + half) / count).min(255) as u8;
                let b = ((b_sum + half) / count).min(255) as u8;
                format!("#{r:02x}{g:02x}{b:02x}")
            }
        };

        // Frame-to-frame motion & changed pixel percentage (|delta| >= 12)
        let (motion, changed_pct) = match &self.prev_gray {
            Some((pw, ph, prev))
                if *pw == sized.width
                    && *ph == sized.height
                    && prev.len() == gray.len()
                    && !gray.is_empty() =>
            {
                let mut diff_sum: u64 = 0;
                let mut changed_count: u64 = 0;
                for (&a, &b) in prev.iter().zip(gray.iter()) {
                    let d = a.abs_diff(b);
                    diff_sum += u64::from(d);
                    if d >= 12 {
                        changed_count += 1;
                    }
                }
                let raw_motion = (diff_sum as f64) / ((gray.len() as f64) * 255.0);
                let motion = (raw_motion * 10_000.0).round() / 10_000.0;
                let raw_pct = (changed_count as f64) * 100.0 / (gray.len() as f64);
                let changed_pct = (raw_pct * 100.0).round() / 100.0;
                (motion, changed_pct)
            }
            _ => (0.0, 0.0),
        };

        (sized, gray, luma, dominant_color, motion, changed_pct)
    }
}

// ============================================================================
// Demand-Activated Shared Display Capture Hub (`DisplayCaptureHub`)
// ============================================================================

/// Lookup key identifying a shared display capture + physics + encode stream.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DisplayHubKey {
    pub monitor_key: Option<String>,
    pub width: Option<u32>,
    pub mode: DisplayColorMode,
    pub compression: DisplayCompression,
    pub prefer_jpeg: bool,
    pub interval_us: u64,
}

struct ActiveDisplayCapture {
    tx: broadcast::Sender<Arc<Result<DisplayStreamPacket, S2Error>>>,
    stop: Arc<AtomicBool>,
    _join: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for ActiveDisplayCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Active subscriber handle to a shared [`DisplayCaptureHub`] capture stream.
///
/// Dropping the last subscriber for a [`DisplayHubKey`] immediately signals the
/// underlying capture+encode thread to exit (0% idle CPU).
pub struct DisplayCaptureSubscription {
    _capture: Arc<ActiveDisplayCapture>,
    pub rx: broadcast::Receiver<Arc<Result<DisplayStreamPacket, S2Error>>>,
}

impl DisplayCaptureSubscription {
    /// Returns the number of concurrent subscribers sharing this capture+encode worker.
    pub fn shared_subscriber_count(&self) -> usize {
        Arc::strong_count(&self._capture)
    }
}

/// Demand-activated shared broadcaster for display capture streams.
///
/// Multiple concurrent subscribers requesting the same `(monitor, width, mode, compression,
/// prefer_jpeg, interval_us)` share ONE background capture + screen-physics + encode worker
/// with zero Base64 overhead.
#[derive(Default)]
pub struct DisplayCaptureHub {
    streams: Mutex<HashMap<DisplayHubKey, Weak<ActiveDisplayCapture>>>,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

impl DisplayCaptureHub {
    pub fn new() -> Self {
        Self {
            streams: Mutex::new(HashMap::new()),
        }
    }

    /// Subscribes to a shared display capture stream, spawning a background capture+encode
    /// worker only on first subscriber.
    pub fn subscribe(
        &self,
        adapter: &Arc<dyn PlatformAdapter>,
        monitor_key: Option<&str>,
        opts: DisplayCaptureOptions,
        prefer_jpeg: bool,
        interval: Duration,
    ) -> Result<DisplayCaptureSubscription, S2Error> {
        let norm_monitor = monitor_key
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let interval_us = (interval.as_micros().min(u64::MAX as u128) as u64).max(8_000);
        let key = DisplayHubKey {
            monitor_key: norm_monitor.clone(),
            width: opts.width,
            mode: opts.mode,
            compression: opts.compression,
            prefer_jpeg,
            interval_us,
        };

        let mut guard = self
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, weak| weak.strong_count() > 0);

        if let Some(existing) = guard.get(&key).and_then(Weak::upgrade) {
            let rx = existing.tx.subscribe();
            return Ok(DisplayCaptureSubscription {
                _capture: existing,
                rx,
            });
        }

        let (tx, rx) = broadcast::channel::<Arc<Result<DisplayStreamPacket, S2Error>>>(32);
        let stop = Arc::new(AtomicBool::new(false));

        let worker_tx = tx.clone();
        let worker_stop = Arc::clone(&stop);
        let worker_adapter = Arc::clone(adapter);
        let worker_monitor = norm_monitor;

        let join_handle = std::thread::Builder::new()
            .name("s2-display-hub".to_owned())
            .spawn(move || {
                let mut tracker = ScreenPhysicsTracker::new();
                let mut session: Option<Box<dyn DisplayCaptureSession>> =
                    match worker_adapter.open_display_session(worker_monitor.as_deref(), opts) {
                        Some(Ok(sess)) => Some(sess),
                        Some(Err(_)) | None => None,
                    };
                let mut last_packet: Option<DisplayStreamPacket> = None;

                let target_interval = Duration::from_micros(interval_us);
                let low_fps_mode = target_interval >= Duration::from_millis(100);
                let sleep_slice = Duration::from_millis(2);
                let mut next_deadline = Instant::now() + target_interval;

                while !worker_stop.load(Ordering::Relaxed) {
                    let frame_res: Result<Option<RawDisplayImage>, S2Error> =
                        if let Some(sess) = session.as_mut() {
                            match sess.capture_next() {
                                Ok(maybe_raw) => Ok(maybe_raw),
                                Err(_) => {
                                    // Drop degraded persistent session and fall back cleanly.
                                    session = None;
                                    worker_adapter
                                        .capture_display_screenshot(worker_monitor.as_deref(), opts)
                                        .map(Some)
                                }
                            }
                        } else {
                            worker_adapter
                                .capture_display_screenshot(worker_monitor.as_deref(), opts)
                                .map(Some)
                        };

                    match frame_res {
                        Ok(Some(raw)) => {
                            let packet = tracker.process_encoded(
                                worker_adapter.as_ref(),
                                &raw,
                                opts,
                                prefer_jpeg,
                                now_epoch_ms(),
                                false,
                            );
                            last_packet = Some(packet.clone());
                            let _ = worker_tx.send(Arc::new(Ok(packet)));
                        }
                        Ok(None) => {
                            if let Some(prev) = &last_packet {
                                // Zero-CPU / zero-encode reuse of the previous compressed payload.
                                let mut reused_frame = prev.frame.clone();
                                reused_frame.ts_ms = now_epoch_ms();
                                reused_frame.motion = 0.0;
                                reused_frame.changed_pct = 0.0;
                                let packet = DisplayStreamPacket {
                                    frame: reused_frame,
                                    raw_bytes: Arc::clone(&prev.raw_bytes),
                                };
                                let _ = worker_tx.send(Arc::new(Ok(packet)));
                            } else {
                                // Static desktop on first frame: fall back to stateless capture
                                // so subscribers receive an initial image immediately.
                                match worker_adapter
                                    .capture_display_screenshot(worker_monitor.as_deref(), opts)
                                {
                                    Ok(raw) => {
                                        let packet = tracker.process_encoded(
                                            worker_adapter.as_ref(),
                                            &raw,
                                            opts,
                                            prefer_jpeg,
                                            now_epoch_ms(),
                                            false,
                                        );
                                        last_packet = Some(packet.clone());
                                        let _ = worker_tx.send(Arc::new(Ok(packet)));
                                    }
                                    Err(err) => {
                                        let _ = worker_tx.send(Arc::new(Err(err)));
                                        break;
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            let _ = worker_tx.send(Arc::new(Err(err)));
                            break;
                        }
                    }

                    // High-precision drift-free pacing loop in short slices so last-subscriber
                    // drop exits promptly while low-FPS streams stay near 0% CPU.
                    while !worker_stop.load(Ordering::Relaxed) {
                        let now = Instant::now();
                        if now >= next_deadline {
                            break;
                        }
                        let rem = next_deadline.saturating_duration_since(now);
                        if rem > sleep_slice {
                            std::thread::sleep(sleep_slice);
                        } else if low_fps_mode {
                            std::thread::sleep(Duration::from_millis(1));
                        } else {
                            std::thread::yield_now();
                        }
                    }

                    let after_wait = Instant::now();
                    let candidate = next_deadline + target_interval;
                    next_deadline = if candidate <= after_wait {
                        after_wait + target_interval
                    } else {
                        candidate
                    };
                }
            })
            .map_err(|e| S2Error::Adapter(format!("failed to spawn display capture worker: {e}")))?;

        let capture = Arc::new(ActiveDisplayCapture {
            tx,
            stop,
            _join: Mutex::new(Some(join_handle)),
        });
        guard.insert(key, Arc::downgrade(&capture));

        Ok(DisplayCaptureSubscription {
            _capture: capture,
            rx,
        })
    }

    /// Returns the number of currently active shared display capture workers.
    pub fn active_stream_count(&self) -> usize {
        let mut guard = self
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, weak| weak.strong_count() > 0);
        guard.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::FixtureAdapter;

    /// Pure-Rust RFC-1951 bit reader + fixed-Huffman/stored zlib inflater used to verify
    /// 100% standards compliance of our PNG encoders byte-for-byte.
    struct BitReader<'a> {
        data: &'a [u8],
        pos: usize,
        acc: u32,
        bits: u32,
    }

    impl<'a> BitReader<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self {
                data,
                pos: 0,
                acc: 0,
                bits: 0,
            }
        }

        fn ensure(&mut self, n: u32) {
            while self.bits < n {
                assert!(self.pos < self.data.len(), "unexpected EOF in deflate bitstream");
                self.acc |= u32::from(self.data[self.pos]) << self.bits;
                self.pos += 1;
                self.bits += 8;
            }
        }

        fn read_lsb(&mut self, n: u32) -> u32 {
            if n == 0 {
                return 0;
            }
            self.ensure(n);
            let val = self.acc & ((1u32 << n) - 1);
            self.acc >>= n;
            self.bits -= n;
            val
        }

        fn align_byte(&mut self) {
            let discard = self.bits % 8;
            if discard > 0 {
                self.acc >>= discard;
                self.bits -= discard;
            }
        }

        fn read_aligned_u16(&mut self) -> u16 {
            self.align_byte();
            let lo = self.read_lsb(8) as u16;
            let hi = self.read_lsb(8) as u16;
            lo | (hi << 8)
        }

        fn read_fixed_lit_len(&mut self) -> u16 {
            // Read 7 bits MSB-first from the LSB-first stream.
            let mut code = 0u32;
            for _ in 0..7 {
                code = (code << 1) | self.read_lsb(1);
            }
            if code <= 0x17 {
                return 256 + code as u16;
            }
            code = (code << 1) | self.read_lsb(1);
            if (0x30..=0xBF).contains(&code) {
                return (code - 0x30) as u16;
            }
            if (0xC0..=0xC7).contains(&code) {
                return 280 + (code - 0xC0) as u16;
            }
            code = (code << 1) | self.read_lsb(1);
            assert!(
                (0x190..=0x1FF).contains(&code),
                "invalid fixed Huffman code 0x{code:X}"
            );
            144 + (code - 0x190) as u16
        }

        fn read_fixed_dist_code(&mut self) -> usize {
            let mut code = 0u32;
            for _ in 0..5 {
                code = (code << 1) | self.read_lsb(1);
            }
            assert!(code < 30, "invalid fixed distance code {code}");
            code as usize
        }
    }

    fn inflate_zlib(zlib: &[u8]) -> Vec<u8> {
        assert!(zlib.len() >= 6, "truncated zlib stream");
        assert_eq!(zlib[0], 0x78);
        assert_eq!((u16::from(zlib[0]) * 256 + u16::from(zlib[1])) % 31, 0);

        let mut br = BitReader::new(&zlib[2..zlib.len() - 4]);
        let mut out = Vec::new();
        loop {
            let bfinal = br.read_lsb(1);
            let btype = br.read_lsb(2);
            match btype {
                0 => {
                    let len = br.read_aligned_u16();
                    let nlen = br.read_aligned_u16();
                    assert_eq!(len, !nlen, "stored block NLEN mismatch");
                    for _ in 0..len {
                        out.push(br.read_lsb(8) as u8);
                    }
                }
                1 => loop {
                    let sym = br.read_fixed_lit_len();
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let len_idx = (sym - 257) as usize;
                        assert!(len_idx < LEN_BASE.len(), "invalid length symbol {sym}");
                        let length = usize::from(LEN_BASE[len_idx])
                            + br.read_lsb(u32::from(LEN_EXTRA[len_idx])) as usize;
                        let dist_idx = br.read_fixed_dist_code();
                        let dist = usize::from(DIST_BASE[dist_idx])
                            + br.read_lsb(u32::from(DIST_EXTRA[dist_idx])) as usize;
                        assert!(dist >= 1 && dist <= out.len(), "invalid back-reference dist {dist}");
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    }
                },
                other => panic!("unexpected deflate BTYPE={other}"),
            }
            if bfinal == 1 {
                break;
            }
        }

        let stored_adler = u32::from_be_bytes(zlib[zlib.len() - 4..].try_into().unwrap());
        assert_eq!(stored_adler, adler32(&out), "zlib Adler-32 mismatch");
        out
    }

    /// Parses PNG chunks, verifies signature, chunk order, CRC-32, zlib/deflate stream,
    /// Adler-32, and reconstructs exact unfiltered pixel bytes!
    fn decode_and_verify_png(
        png: &[u8],
        expected_w: u32,
        expected_h: u32,
        expected_color_type: u8,
    ) -> Vec<u8> {
        assert!(png.len() >= 8 + 25 + 12 + 12);
        assert_eq!(&png[0..8], &PNG_SIGNATURE);

        let mut pos = 8usize;
        let mut seen_types: Vec<[u8; 4]> = Vec::new();
        let mut idat_bytes = Vec::new();

        while pos < png.len() {
            assert!(pos + 12 <= png.len(), "truncated PNG chunk header");
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let chunk_type: [u8; 4] = png[pos + 4..pos + 8].try_into().unwrap();
            let data_start = pos + 8;
            let data_end = data_start + len;
            assert!(data_end + 4 <= png.len(), "truncated PNG chunk payload");
            let data = &png[data_start..data_end];
            let stored_crc = u32::from_be_bytes(png[data_end..data_end + 4].try_into().unwrap());
            let computed_crc = crc32_slices(&[&chunk_type, data]);
            assert_eq!(
                stored_crc,
                computed_crc,
                "CRC-32 mismatch on chunk {:?}",
                std::str::from_utf8(&chunk_type)
            );

            if chunk_type == *b"IHDR" {
                assert_eq!(len, 13);
                assert_eq!(u32::from_be_bytes(data[0..4].try_into().unwrap()), expected_w);
                assert_eq!(u32::from_be_bytes(data[4..8].try_into().unwrap()), expected_h);
                assert_eq!(data[8], 8);
                assert_eq!(data[9], expected_color_type);
                assert_eq!(data[10], 0);
                assert_eq!(data[11], 0);
                assert_eq!(data[12], 0);
            } else if chunk_type == *b"IDAT" {
                idat_bytes.extend_from_slice(data);
            } else if chunk_type == *b"IEND" {
                assert_eq!(len, 0);
                assert_eq!(stored_crc, 0xAE42_6082);
            }

            seen_types.push(chunk_type);
            pos = data_end + 4;
        }
        assert_eq!(pos, png.len());
        assert_eq!(seen_types, vec![*b"IHDR", *b"IDAT", *b"IEND"]);

        let inflated = inflate_zlib(&idat_bytes);
        let bpp = if expected_color_type == 2 { 3 } else { 1 };
        let row_bytes = (expected_w as usize) * bpp;
        assert_eq!(inflated.len(), (expected_h as usize) * (1 + row_bytes));

        // Unfilter scanlines (supports Filter 0 None & Filter 1 Sub)
        let mut pixels = Vec::with_capacity((expected_h as usize) * row_bytes);
        for y in 0..(expected_h as usize) {
            let row_start = y * (1 + row_bytes);
            let filter_type = inflated[row_start];
            let filt = &inflated[row_start + 1..row_start + 1 + row_bytes];
            let out_row_start = pixels.len();
            match filter_type {
                0 => pixels.extend_from_slice(filt),
                1 => {
                    for x in 0..row_bytes {
                        let left = if x >= bpp {
                            pixels[out_row_start + x - bpp]
                        } else {
                            0
                        };
                        pixels.push(filt[x].wrapping_add(left));
                    }
                }
                other => panic!("unexpected PNG filter type {other}"),
            }
        }
        pixels
    }

    #[test]
    fn png_encoder_rgb_and_gray_produce_valid_chunks_and_multiblock_deflate() {
        let rgb = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let png_rgb = encode_png_rgb(2, 2, &rgb);
        assert_eq!(decode_and_verify_png(&png_rgb, 2, 2, 2), rgb);

        let gray = rgb_to_gray(&rgb);
        assert_eq!(gray.len(), 4);
        assert_eq!(gray[3], 255);
        let png_gray = encode_png_gray(2, 2, &gray);
        assert_eq!(decode_and_verify_png(&png_gray, 2, 2, 0), gray);

        let w = 200u32;
        let h = 150u32;
        let big_rgb = vec![0x5Au8; (w * h * 3) as usize];
        let big_png = encode_png_rgb(w, h, &big_rgb);
        assert_eq!(decode_and_verify_png(&big_png, w, h, 2), big_rgb);
    }

    #[test]
    fn deflate_png_roundtrips_exact_pixels_and_compresses_desktop_frame_below_30_percent() {
        // Synthesize a realistic 256x144 desktop UI frame: dark editor chrome, sidebar,
        // gradient title bar, status bar, and text-like scanline bands.
        let w = 256u32;
        let h = 144u32;
        let mut desktop_rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 3) as usize;
                let (r, g, b) = if y < 14 {
                    // Subtle gradient window titlebar
                    (28 + (x / 16) as u8, 32 + (x / 16) as u8, 46 + (x / 12) as u8)
                } else if y >= h - 10 {
                    // Accent status bar
                    (0, 122, 204)
                } else if x < 48 {
                    // File explorer sidebar
                    (37, 37, 38)
                } else if (y % 8 == 2 || y % 8 == 3) && x > 56 && x < 220 && ((x + y * 3) % 7 != 0)
                {
                    // Code-like syntax highlighted glyphs
                    (212, 212, 212)
                } else {
                    // Editor canvas background
                    (30, 30, 30)
                };
                desktop_rgb[idx] = r;
                desktop_rgb[idx + 1] = g;
                desktop_rgb[idx + 2] = b;
            }
        }

        let raw_png = encode_png_rgb(w, h, &desktop_rgb);
        let deflate_png = encode_png_deflate_rgb(w, h, &desktop_rgb);

        // 100% lossless byte-for-byte inflate & unfilter round-trip!
        let decoded_rgb = decode_and_verify_png(&deflate_png, w, h, 2);
        assert_eq!(decoded_rgb, desktop_rgb);

        // Must compress to well under 30% of stored PNG size
        let ratio = (deflate_png.len() as f64) / (raw_png.len() as f64);
        println!(
            "256x144 desktop PNG: raw={} B, deflate={} B ({:.2}% of raw, {:.1}x smaller)",
            raw_png.len(),
            deflate_png.len(),
            ratio * 100.0,
            (raw_png.len() as f64) / (deflate_png.len() as f64)
        );
        assert!(
            ratio < 0.30,
            "expected deflate PNG < 30% of stored PNG ({} B vs {} B, ratio {:.2}%)",
            deflate_png.len(),
            raw_png.len(),
            ratio * 100.0
        );

        // Also verify grayscale deflate PNG roundtrip + compression!
        let desktop_gray = rgb_to_gray(&desktop_rgb);
        let raw_gray_png = encode_png_gray(w, h, &desktop_gray);
        let deflate_gray_png = encode_png_deflate_gray(w, h, &desktop_gray);
        let decoded_gray = decode_and_verify_png(&deflate_gray_png, w, h, 0);
        assert_eq!(decoded_gray, desktop_gray);
        assert!(deflate_gray_png.len() * 3 < raw_gray_png.len());
    }

    #[test]
    fn compression_ladder_honors_none_lossless_lossy_and_auto_defaults_lossless() {
        let adapter = FixtureAdapter;
        let img = RawDisplayImage {
            monitor_id: "mon-1".into(),
            width: 64,
            height: 36,
            native_width: 1920,
            native_height: 1080,
            rgb: [40, 80, 120].repeat(64 * 36),
        };

        let none_enc = encode_display_with_ladder(
            &adapter,
            &img,
            DisplayCaptureOptions {
                width: None,
                mode: DisplayColorMode::Rgb,
                compression: DisplayCompression::None,
            },
            false,
        );
        assert_eq!(none_enc.encoder, "rust/raw-png");
        assert_eq!(none_enc.mime, "image/png");

        let auto_enc = encode_display_with_ladder(
            &adapter,
            &img,
            DisplayCaptureOptions::default(),
            false,
        );
        assert_eq!(auto_enc.encoder, "rust/deflate-png");
        assert_eq!(auto_enc.mime, "image/png");
        assert!(auto_enc.bytes.len() < none_enc.bytes.len());

        // FixtureAdapter has no native JPEG hook, so Lossy falls back cleanly to rust/deflate-png
        let lossy_fallback = encode_display_with_ladder(
            &adapter,
            &img,
            DisplayCaptureOptions {
                width: None,
                mode: DisplayColorMode::Rgb,
                compression: DisplayCompression::Lossy,
            },
            true,
        );
        assert_eq!(lossy_fallback.encoder, "rust/deflate-png");
        assert_eq!(lossy_fallback.mime, "image/png");
    }

    #[test]
    fn resize_rgb_aspect_preserves_16_by_9_and_clamps_upscale() {
        let src_w = 1920u32;
        let src_h = 1080u32;
        let mut src = vec![0u8; (src_w * src_h * 3) as usize];
        for px in src.as_chunks_mut::<3>().0 {
            px[0] = 0xFF;
            px[1] = 0x80;
            px[2] = 0x20;
        }
        let (dw, dh, dst) = resize_rgb_aspect(&src, src_w, src_h, 320);
        assert_eq!((dw, dh), (320, 180));
        assert_eq!(dst.len(), 320 * 180 * 3);
        assert_eq!(&dst[0..3], &[0xFF, 0x80, 0x20]);

        let small = vec![10, 20, 30, 40, 50, 60];
        let (nw, nh, out) = resize_rgb_aspect(&small, 2, 1, 100);
        assert_eq!((nw, nh), (2, 1));
        assert_eq!(out, small);
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn screen_physics_tracker_detects_static_vs_moving_frames() {
        let mut tracker = ScreenPhysicsTracker::new();
        let solid_a = RawDisplayImage {
            monitor_id: "mon-1".into(),
            width: 64,
            height: 36,
            native_width: 1920,
            native_height: 1080,
            rgb: [40, 80, 120].repeat(64 * 36),
        };
        let opts = DisplayCaptureOptions {
            width: Some(32),
            mode: DisplayColorMode::Rgb,
            compression: DisplayCompression::Auto,
        };

        let (f1, png1) = tracker.process(&solid_a, opts, 1_000);
        assert_eq!(f1.width, 32);
        assert_eq!(f1.height, 18);
        assert_eq!(f1.motion, 0.0);
        assert_eq!(f1.changed_pct, 0.0);
        assert_eq!(f1.dominant_color, "#285078");
        assert_eq!(f1.encoder, "rust/deflate-png");
        assert!(f1.luma > 0.2 && f1.luma < 0.4);
        assert_eq!(f1.bytes, png1.len() as u64);
        assert_eq!(decode_and_verify_png(&png1, 32, 18, 2).len(), 32 * 18 * 3);

        let (f2, _png2) = tracker.process(&solid_a, opts, 1_500);
        assert_eq!(f2.motion, 0.0);
        assert_eq!(f2.changed_pct, 0.0);

        let solid_b = RawDisplayImage {
            monitor_id: "mon-1".into(),
            width: 64,
            height: 36,
            native_width: 1920,
            native_height: 1080,
            rgb: [220, 220, 220].repeat(64 * 36),
        };
        let (f3, png3) = tracker.process(
            &solid_b,
            DisplayCaptureOptions {
                width: Some(32),
                mode: DisplayColorMode::Gray,
                compression: DisplayCompression::Auto,
            },
            2_000,
        );
        assert!(f3.motion > 0.4, "expected large motion, got {}", f3.motion);
        assert_eq!(f3.changed_pct, 100.0);
        assert_eq!(f3.mode, "gray");
        assert_eq!(f3.encoder, "rust/deflate-png");
        assert_eq!(f3.dominant_color, "#dcdcdc");
        assert_eq!(decode_and_verify_png(&png3, 32, 18, 0).len(), 32 * 18);
    }

    #[tokio::test]
    async fn display_capture_hub_shares_worker_and_stops_at_zero_subscribers() {
        let hub = DisplayCaptureHub::new();
        let adapter: Arc<dyn PlatformAdapter> = Arc::new(FixtureAdapter);
        let opts = DisplayCaptureOptions {
            width: Some(64),
            mode: DisplayColorMode::Rgb,
            compression: DisplayCompression::Auto,
        };

        assert_eq!(hub.active_stream_count(), 0);
        let mut sub1 = hub
            .subscribe(&adapter, None, opts, false, Duration::from_millis(20))
            .unwrap();
        let mut sub2 = hub
            .subscribe(&adapter, None, opts, false, Duration::from_millis(20))
            .unwrap();

        assert_eq!(hub.active_stream_count(), 1);
        assert_eq!(sub1.shared_subscriber_count(), 2);
        assert_eq!(sub2.shared_subscriber_count(), 2);

        let p1 = sub1.rx.recv().await.unwrap().as_ref().clone().unwrap();
        let p2 = sub2.rx.recv().await.unwrap().as_ref().clone().unwrap();
        assert_eq!(p1.frame.encoder, "rust/deflate-png");
        assert!(p1.frame.data_b64.is_empty(), "hub must skip Base64 on shared broadcast");
        assert!(!p1.raw_bytes.is_empty());
        assert_eq!(p2.frame.width, 64);

        // Lazy Base64 populates on demand
        let with_b64 = p1.frame_with_b64();
        assert!(!with_b64.data_b64.is_empty());

        drop(sub1);
        assert_eq!(hub.active_stream_count(), 1);
        drop(sub2);
        assert_eq!(hub.active_stream_count(), 0);
    }

    #[tokio::test]
    async fn display_capture_hub_uses_persistent_session_and_reuses_unchanged_frames() {
        use std::sync::atomic::AtomicUsize;

        struct MockSession {
            step: usize,
            calls: Arc<AtomicUsize>,
        }

        impl DisplayCaptureSession for MockSession {
            fn capture_next(&mut self) -> Result<Option<RawDisplayImage>, S2Error> {
                let cur = self.step;
                self.step += 1;
                self.calls.fetch_add(1, Ordering::SeqCst);
                match cur {
                    // First frame reports no GPU diff -> hub falls back to stateless screenshot
                    0 => Ok(None),
                    // Second frame delivers a changed solid white image
                    1 => Ok(Some(RawDisplayImage {
                        monitor_id: "mon-mock".into(),
                        width: 32,
                        height: 18,
                        native_width: 1920,
                        native_height: 1080,
                        rgb: vec![240u8; 32 * 18 * 3],
                    })),
                    // Subsequent frames report unchanged GPU state -> zero-encode reuse
                    _ => Ok(None),
                }
            }
        }

        struct SessionMockAdapter {
            open_count: Arc<AtomicUsize>,
            session_calls: Arc<AtomicUsize>,
            fallback_calls: Arc<AtomicUsize>,
        }

        impl PlatformAdapter for SessionMockAdapter {
            fn info(&self) -> s2_spec::AdapterInfo {
                FixtureAdapter.info()
            }
            fn host_facts(&self) -> Result<crate::adapter::HostFacts, S2Error> {
                FixtureAdapter.host_facts()
            }
            fn memory_pools(&self) -> Result<Vec<s2_spec::MemoryPool>, S2Error> {
                FixtureAdapter.memory_pools()
            }
            fn storage_volumes(&self) -> Result<Vec<s2_spec::StorageVolume>, S2Error> {
                FixtureAdapter.storage_volumes()
            }
            fn devices(
                &self,
            ) -> Result<(Vec<s2_spec::DeviceRecord>, Vec<s2_spec::DeviceExport>), S2Error> {
                FixtureAdapter.devices()
            }
            fn services(
                &self,
                point_key: Option<&str>,
            ) -> Result<Vec<s2_spec::ServiceRecord>, S2Error> {
                FixtureAdapter.services(point_key)
            }
            fn processes(&self) -> Result<Vec<s2_spec::ProcessRecord>, S2Error> {
                FixtureAdapter.processes()
            }
            fn sockets(&self) -> Result<Vec<s2_spec::SocketBinding>, S2Error> {
                FixtureAdapter.sockets()
            }
            fn metrics(&self) -> Result<Vec<s2_spec::MetricSample>, S2Error> {
                FixtureAdapter.metrics()
            }
            fn service_verb(
                &self,
                id: &str,
                verb: s2_spec::ServiceVerb,
                dry_run: bool,
            ) -> Result<s2_spec::MutationReceipt, S2Error> {
                FixtureAdapter.service_verb(id, verb, dry_run)
            }
            fn open_display_session(
                &self,
                _monitor_key: Option<&str>,
                _opts: DisplayCaptureOptions,
            ) -> Option<Result<Box<dyn DisplayCaptureSession>, S2Error>> {
                self.open_count.fetch_add(1, Ordering::SeqCst);
                Some(Ok(Box::new(MockSession {
                    step: 0,
                    calls: Arc::clone(&self.session_calls),
                })))
            }
            fn capture_display_screenshot(
                &self,
                _monitor_key: Option<&str>,
                _opts: DisplayCaptureOptions,
            ) -> Result<RawDisplayImage, S2Error> {
                self.fallback_calls.fetch_add(1, Ordering::SeqCst);
                Ok(RawDisplayImage {
                    monitor_id: "mon-mock".into(),
                    width: 32,
                    height: 18,
                    native_width: 1920,
                    native_height: 1080,
                    rgb: vec![20u8; 32 * 18 * 3],
                })
            }
        }

        let open_count = Arc::new(AtomicUsize::new(0));
        let session_calls = Arc::new(AtomicUsize::new(0));
        let fallback_calls = Arc::new(AtomicUsize::new(0));

        let adapter: Arc<dyn PlatformAdapter> = Arc::new(SessionMockAdapter {
            open_count: Arc::clone(&open_count),
            session_calls: Arc::clone(&session_calls),
            fallback_calls: Arc::clone(&fallback_calls),
        });
        let hub = DisplayCaptureHub::new();
        let opts = DisplayCaptureOptions {
            width: Some(32),
            mode: DisplayColorMode::Rgb,
            compression: DisplayCompression::Auto,
        };

        let mut sub = hub
            .subscribe(&adapter, None, opts, false, Duration::from_micros(16_667))
            .unwrap();

        let p1 = sub.rx.recv().await.unwrap().as_ref().clone().unwrap();
        let p2 = sub.rx.recv().await.unwrap().as_ref().clone().unwrap();
        let p3 = sub.rx.recv().await.unwrap().as_ref().clone().unwrap();

        // Session opened exactly once; fallback called once only for initial static frame.
        assert_eq!(open_count.load(Ordering::SeqCst), 1);
        assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);
        assert!(session_calls.load(Ordering::SeqCst) >= 3);

        // Frame 1 came from fallback (dark), frame 2 from session (bright, high motion).
        assert_eq!(p1.frame.dominant_color, "#141414");
        assert_eq!(p2.frame.dominant_color, "#f0f0f0");
        assert!(p2.frame.motion > 0.5);
        assert_eq!(p2.frame.changed_pct, 100.0);

        // Frame 3 reused frame 2's encoded Arc<Vec<u8>> directly with zero motion.
        assert!(
            Arc::ptr_eq(&p2.raw_bytes, &p3.raw_bytes),
            "unchanged GPU frame must reuse previous encoded Arc buffer"
        );
        assert_eq!(p3.frame.motion, 0.0);
        assert_eq!(p3.frame.changed_pct, 0.0);
        assert!(p3.frame.ts_ms >= p2.frame.ts_ms);

        drop(sub);
        assert_eq!(hub.active_stream_count(), 0);
    }
}
