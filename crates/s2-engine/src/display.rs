use crate::adapter::{PlatformAdapter, S2Error};
use s2_spec::{
    DisplayCaptureOptions, DisplayColorMode, DisplayCompression, DisplayPreviewFrame,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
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
    /// A pipelined source can pace its requests at the requested interval.
    /// Returning true delegates pacing to that source until it fails.
    fn start_paced(&mut self, _interval: Duration) -> bool {
        false
    }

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

    // For modest reductions each output pixel covers 1, 2 or 4 inputs.
    // Compute horizontal spans once and use exact rounded averages without
    // dividing inside the pixel loop. Keep the general path for short buffers.
    if src_w <= dst_w.saturating_mul(2)
        && src_h <= dst_h.saturating_mul(2)
        && src_w_u64 * src_h_u64 <= (src.len() / 3) as u64
    {
        let columns: Vec<_> = (0..dst_w_u64)
            .map(|x| {
                let left = x * src_w_u64 / dst_w_u64;
                let right = (x + 1) * src_w_u64 / dst_w_u64 - 1;
                (left as usize, right as usize)
            })
            .collect();
        let pixels = src.as_chunks::<3>().0;
        for (y, row) in out.chunks_exact_mut(dst_w_usize * 3).enumerate() {
            let top = (y as u64 * src_h_u64 / dst_h_u64) as usize * src_w_usize;
            let bottom = (((y as u64 + 1) * src_h_u64 / dst_h_u64) as usize - 1) * src_w_usize;
            for (dst, &(x0, x1)) in row.as_chunks_mut::<3>().0.iter_mut().zip(&columns) {
                let a = pixels[top + x0];
                if top == bottom && x0 == x1 {
                    *dst = a;
                } else {
                    let b = pixels[top + x1];
                    let c = pixels[bottom + x0];
                    let d = pixels[bottom + x1];
                    for k in 0..3 {
                        dst[k] = ((u16::from(a[k])
                            + u16::from(b[k])
                            + u16::from(c[k])
                            + u16::from(d[k])
                            + 2)
                            >> 2) as u8;
                    }
                }
            }
        }
        return (dst_w, dst_h, out);
    }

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
                    while m + 8 <= max_len && data[c + m..c + m + 8] == data[pos + m..pos + m + 8] {
                        m += 8;
                    }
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
    let mut filtered = vec![0; raw_len];

    for y in 0..(height as usize) {
        let start = y * (row_bytes + 1);
        filtered[start] = 0x01; // PNG Filter Type 1: Sub (cur[x] - cur[x - bpp])
        let row_start = y * row_bytes;
        let dst = &mut filtered[start + 1..start + 1 + row_bytes];
        if row_bytes >= bpp
            && let Some(row) = pixels.get(row_start..row_start + row_bytes)
        {
            dst[..bpp].copy_from_slice(&row[..bpp]);
            for ((out, &cur), &left) in dst[bpp..].iter_mut().zip(&row[bpp..]).zip(row) {
                *out = cur.wrapping_sub(left);
            }
            continue;
        }
        for (x, out) in dst.iter_mut().enumerate() {
            let cur = pixels.get(row_start + x).copied().unwrap_or(0);
            let left = if x >= bpp {
                pixels.get(row_start + x - bpp).copied().unwrap_or(0)
            } else {
                0
            };
            *out = cur.wrapping_sub(left);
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

// ============================================================================
// Pure-Rust RFC-2083 PNG Decoder + Full RFC-1950/1951 Deflate Inflater
// ============================================================================

const MAX_PNG_DIMENSION: u32 = 16_384;
const MAX_PNG_DECODED_BYTES: usize = 64 * 1024 * 1024;

const DEFLATE_FAST_BITS: u32 = 9;
const DEFLATE_FAST_SIZE: usize = 1 << DEFLATE_FAST_BITS;
const DEFLATE_FAST_MASK: usize = DEFLATE_FAST_SIZE - 1;

const CODE_LEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

struct DeflateBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    bits: u32,
}

impl<'a> DeflateBitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            bits: 0,
        }
    }

    #[inline]
    fn refill(&mut self) {
        while self.bits <= 56 && self.pos < self.data.len() {
            self.acc |= u64::from(self.data[self.pos]) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
    }

    #[inline]
    fn read_lsb(&mut self, n: u32) -> Result<u32, String> {
        debug_assert!(n <= 24);
        if n == 0 {
            return Ok(0);
        }
        if self.bits < n {
            self.refill();
            if self.bits < n {
                return Err("unexpected EOF in deflate bitstream".to_owned());
            }
        }
        let val = (self.acc & ((1u64 << n) - 1)) as u32;
        self.acc >>= n;
        self.bits -= n;
        Ok(val)
    }

    /// Discards remaining bits in the current byte and rewinds any whole buffered bytes
    /// so `self.data[self.pos..]` starts at the exact next byte boundary.
    fn align_to_byte_boundary(&mut self) {
        let discard = self.bits % 8;
        if discard > 0 {
            self.acc >>= discard;
            self.bits -= discard;
        }
        let buffered_bytes = (self.bits / 8) as usize;
        self.pos -= buffered_bytes;
        self.acc = 0;
        self.bits = 0;
    }

    fn read_aligned_bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        debug_assert_eq!(self.bits, 0);
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| "unexpected EOF in aligned deflate stream".to_owned())?;
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
}

/// Canonical RFC-1951 Huffman decoder with a 9-bit O(1) fast lookup table
/// and canonical fallback for 10..=15-bit codes.
struct HuffmanTable {
    fast: [u16; DEFLATE_FAST_SIZE],
    bl_count: [u16; 16],
    first_code: [u32; 16],
    first_sym: [u16; 16],
    sorted_syms: [u16; 288],
    max_bits: usize,
}

impl HuffmanTable {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        if lengths.len() > 288 {
            return Err("Huffman alphabet exceeds 288 symbols".to_owned());
        }

        let mut bl_count = [0u16; 16];
        let mut max_bits = 0usize;
        for &len in lengths {
            if len > 15 {
                return Err(format!("Huffman code length {len} exceeds 15 bits"));
            }
            if len > 0 {
                let l = usize::from(len);
                bl_count[l] += 1;
                if l > max_bits {
                    max_bits = l;
                }
            }
        }

        // Verify the code length distribution is not over-subscribed.
        let mut left: i32 = 1;
        for &count in &bl_count[1..=15] {
            left = (left << 1) - i32::from(count);
            if left < 0 {
                return Err("oversubscribed Huffman tree in deflate stream".to_owned());
            }
        }

        let mut next_code = [0u32; 16];
        let mut first_code = [0u32; 16];
        let mut first_sym = [0u16; 16];
        let mut code = 0u32;
        let mut sym_offset = 0u16;
        for bits in 1..=15 {
            code = (code + u32::from(bl_count[bits - 1])) << 1;
            next_code[bits] = code;
            first_code[bits] = code;
            first_sym[bits] = sym_offset;
            sym_offset += bl_count[bits];
        }

        let mut sorted_syms = [0u16; 288];
        let mut sym_pos = first_sym;
        let mut fast = [0u16; DEFLATE_FAST_SIZE];

        for (sym, &len_u8) in lengths.iter().enumerate() {
            let len = usize::from(len_u8);
            if len == 0 {
                continue;
            }
            let c = next_code[len];
            next_code[len] += 1;

            let idx = usize::from(sym_pos[len]);
            sorted_syms[idx] = sym as u16;
            sym_pos[len] += 1;

            if len <= DEFLATE_FAST_BITS as usize {
                let rev = (c.reverse_bits() >> (32 - len as u32)) as usize;
                let step = 1usize << len;
                let entry = ((len as u16) << DEFLATE_FAST_BITS) | (sym as u16);
                let mut slot = rev;
                while slot < DEFLATE_FAST_SIZE {
                    fast[slot] = entry;
                    slot += step;
                }
            }
        }

        Ok(Self {
            fast,
            bl_count,
            first_code,
            first_sym,
            sorted_syms,
            max_bits,
        })
    }

    #[inline]
    fn decode(&self, br: &mut DeflateBitReader<'_>) -> Result<u16, String> {
        if br.bits < 15 {
            br.refill();
        }
        let entry = self.fast[(br.acc as usize) & DEFLATE_FAST_MASK];
        if entry != 0 {
            let len = u32::from(entry >> DEFLATE_FAST_BITS);
            if len > br.bits {
                return Err("unexpected EOF in deflate Huffman stream".to_owned());
            }
            br.acc >>= len;
            br.bits -= len;
            return Ok(entry & (DEFLATE_FAST_MASK as u16));
        }

        // Slow path for 10..=15-bit codes (or invalid code / empty tree).
        let mut code = 0u32;
        for len in 1..=self.max_bits {
            let bit = br.read_lsb(1)?;
            code = (code << 1) | bit;
            let count = u32::from(self.bl_count[len]);
            let first = self.first_code[len];
            if count > 0 && code >= first && code < first + count {
                let idx = usize::from(self.first_sym[len]) + (code - first) as usize;
                return Ok(self.sorted_syms[idx]);
            }
        }
        Err("invalid Huffman code in deflate stream".to_owned())
    }
}

fn fixed_huffman_tables() -> (&'static HuffmanTable, &'static HuffmanTable) {
    static FIXED: OnceLock<(HuffmanTable, HuffmanTable)> = OnceLock::new();
    let (lit, dist) = FIXED.get_or_init(|| {
        let mut lit_lengths = [0u8; 288];
        lit_lengths[0..=143].fill(8);
        lit_lengths[144..=255].fill(9);
        lit_lengths[256..=279].fill(7);
        lit_lengths[280..=287].fill(8);
        let dist_lengths = [5u8; 32];
        let lit_table =
            HuffmanTable::from_lengths(&lit_lengths).expect("RFC 1951 fixed lit/len table");
        let dist_table =
            HuffmanTable::from_lengths(&dist_lengths).expect("RFC 1951 fixed dist table");
        (lit_table, dist_table)
    });
    (lit, dist)
}

fn read_dynamic_huffman_tables(
    br: &mut DeflateBitReader<'_>,
) -> Result<(HuffmanTable, HuffmanTable), String> {
    let hlit = br.read_lsb(5)? as usize + 257;
    if hlit > 286 {
        return Err(format!("invalid deflate HLIT count {hlit} (max 286)"));
    }
    let hdist = br.read_lsb(5)? as usize + 1;
    let hclen = br.read_lsb(4)? as usize + 4;

    let mut cl_lengths = [0u8; 19];
    for &idx in &CODE_LEN_ORDER[..hclen] {
        cl_lengths[idx] = br.read_lsb(3)? as u8;
    }
    let cl_table = HuffmanTable::from_lengths(&cl_lengths)?;

    let total = hlit + hdist;
    let mut all_lengths = [0u8; 286 + 32];
    let mut i = 0usize;
    while i < total {
        let sym = cl_table.decode(br)?;
        match sym {
            0..=15 => {
                all_lengths[i] = sym as u8;
                i += 1;
            }
            16 => {
                if i == 0 {
                    return Err("deflate code-length repeat (16) with no previous length".to_owned());
                }
                let repeat = 3 + br.read_lsb(2)? as usize;
                if i + repeat > total {
                    return Err("deflate code-length repeat (16) exceeds HLIT+HDIST".to_owned());
                }
                let prev = all_lengths[i - 1];
                all_lengths[i..i + repeat].fill(prev);
                i += repeat;
            }
            17 => {
                let repeat = 3 + br.read_lsb(3)? as usize;
                if i + repeat > total {
                    return Err("deflate zero-length repeat (17) exceeds HLIT+HDIST".to_owned());
                }
                all_lengths[i..i + repeat].fill(0);
                i += repeat;
            }
            18 => {
                let repeat = 11 + br.read_lsb(7)? as usize;
                if i + repeat > total {
                    return Err("deflate zero-length repeat (18) exceeds HLIT+HDIST".to_owned());
                }
                all_lengths[i..i + repeat].fill(0);
                i += repeat;
            }
            other => {
                return Err(format!("invalid deflate code-length symbol {other}"));
            }
        }
    }

    if all_lengths[256] == 0 {
        return Err("dynamic deflate block missing end-of-block symbol (256)".to_owned());
    }

    let lit_table = HuffmanTable::from_lengths(&all_lengths[..hlit])?;
    let dist_table = HuffmanTable::from_lengths(&all_lengths[hlit..total])?;
    Ok((lit_table, dist_table))
}

fn inflate_huffman_block(
    br: &mut DeflateBitReader<'_>,
    lit_table: &HuffmanTable,
    dist_table: &HuffmanTable,
    out: &mut Vec<u8>,
    max_out: usize,
) -> Result<(), String> {
    loop {
        let sym = lit_table.decode(br)?;
        if sym < 256 {
            if out.len() >= max_out {
                return Err(format!(
                    "deflate output exceeds bounded PNG scanline limit ({max_out} bytes)"
                ));
            }
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else if sym <= 285 {
            let len_idx = (sym - 257) as usize;
            let length = usize::from(LEN_BASE[len_idx])
                + br.read_lsb(u32::from(LEN_EXTRA[len_idx]))? as usize;

            let dist_sym = dist_table.decode(br)? as usize;
            if dist_sym >= DIST_BASE.len() {
                return Err(format!("invalid deflate distance symbol {dist_sym}"));
            }
            let dist = usize::from(DIST_BASE[dist_sym])
                + br.read_lsb(u32::from(DIST_EXTRA[dist_sym]))? as usize;
            if dist == 0 || dist > out.len() {
                return Err(format!(
                    "invalid deflate back-reference distance {dist} (output len {})",
                    out.len()
                ));
            }
            if out.len().saturating_add(length) > max_out {
                return Err(format!(
                    "deflate back-reference exceeds bounded PNG scanline limit ({max_out} bytes)"
                ));
            }

            if dist == 1 {
                let byte = out[out.len() - 1];
                out.resize(out.len() + length, byte);
            } else if dist >= length {
                let start = out.len() - dist;
                out.extend_from_within(start..start + length);
            } else {
                for _ in 0..length {
                    let byte = out[out.len() - dist];
                    out.push(byte);
                }
            }
        } else {
            return Err(format!("invalid deflate literal/length symbol {sym}"));
        }
    }
}

/// Inflates an RFC-1950 zlib stream containing RFC-1951 DEFLATE blocks (`BTYPE` 0, 1, 2)
/// with a strict upper bound on output bytes to prevent zip bombs.
fn inflate_zlib_bounded(zlib: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    if zlib.len() < 6 {
        return Err("truncated zlib stream".to_owned());
    }
    let cmf = zlib[0];
    let flg = zlib[1];
    let cm = cmf & 0x0F;
    let cinfo = cmf >> 4;
    if cm != 8 {
        return Err(format!("unsupported zlib compression method {cm} (expected 8)"));
    }
    if cinfo > 7 {
        return Err(format!("invalid zlib window size CINFO={cinfo} (max 7)"));
    }
    if !(u16::from(cmf) * 256 + u16::from(flg)).is_multiple_of(31) {
        return Err("invalid zlib header FCHECK checksum".to_owned());
    }
    if (flg & 0x20) != 0 {
        return Err("unsupported zlib preset dictionary (FDICT=1)".to_owned());
    }

    let max_out = expected_len.saturating_add(64);
    let mut out = Vec::with_capacity(expected_len);
    let mut br = DeflateBitReader::new(&zlib[2..]);

    loop {
        let bfinal = br.read_lsb(1)?;
        let btype = br.read_lsb(2)?;
        match btype {
            0 => {
                br.align_to_byte_boundary();
                let hdr = br
                    .read_aligned_bytes(4)
                    .map_err(|_| "truncated stored deflate block header".to_owned())?;
                let len = u16::from_le_bytes([hdr[0], hdr[1]]);
                let nlen = u16::from_le_bytes([hdr[2], hdr[3]]);
                if len != !nlen {
                    return Err(format!(
                        "stored deflate block NLEN mismatch (len={len}, nlen=0x{nlen:04x})"
                    ));
                }
                let block_len = usize::from(len);
                if out.len().saturating_add(block_len) > max_out {
                    return Err(format!(
                        "stored deflate block exceeds bounded PNG scanline limit ({max_out} bytes)"
                    ));
                }
                let raw = br
                    .read_aligned_bytes(block_len)
                    .map_err(|_| "truncated stored deflate block payload".to_owned())?;
                out.extend_from_slice(raw);
            }
            1 => {
                let (lit_table, dist_table) = fixed_huffman_tables();
                inflate_huffman_block(&mut br, lit_table, dist_table, &mut out, max_out)?;
            }
            2 => {
                let (lit_table, dist_table) = read_dynamic_huffman_tables(&mut br)?;
                inflate_huffman_block(&mut br, &lit_table, &dist_table, &mut out, max_out)?;
            }
            _ => {
                return Err(format!("invalid deflate block type BTYPE={btype}"));
            }
        }
        if bfinal == 1 {
            break;
        }
    }

    br.align_to_byte_boundary();
    let trailer = br
        .read_aligned_bytes(4)
        .map_err(|_| "truncated zlib Adler-32 trailer".to_owned())?;
    let stored_adler = u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let computed_adler = adler32(&out);
    if stored_adler != computed_adler {
        return Err(format!(
            "zlib Adler-32 mismatch: stored 0x{stored_adler:08x}, computed 0x{computed_adler:08x}"
        ));
    }

    Ok(out)
}

#[inline]
fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a_i = i32::from(a);
    let b_i = i32::from(b);
    let c_i = i32::from(c);
    let p = a_i + b_i - c_i;
    let pa = (p - a_i).abs();
    let pb = (p - b_i).abs();
    let pc = (p - c_i).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Decodes a standard 8-bit non-interlaced RFC-2083 PNG image into tightly packed `RGB24`
/// (`width * height * 3` bytes) purely in-process with zero external dependencies.
///
/// Supports color types `0` (Grayscale), `2` (RGB), `3` (Indexed palette via `PLTE`),
/// `4` (Grayscale + Alpha), and `6` (RGBA), all 5 PNG scanline filters (`None`, `Sub`,
/// `Up`, `Average`, `Paeth`), multiple concatenated `IDAT` chunks, and all three RFC-1951
/// DEFLATE block types (stored, fixed Huffman, and dynamic Huffman).
///
/// Returns a descriptive `Err` for unsupported formats (such as non-8-bit depth or Adam7
/// interlacing) so callers can cleanly fall back to external decoders if available.
pub fn decode_png_rgb24(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.len() < 8 || bytes[..8] != PNG_SIGNATURE {
        return Err("invalid PNG signature".to_owned());
    }

    struct Ihdr {
        width: u32,
        height: u32,
        color_type: u8,
        bpp: usize,
        row_bytes: usize,
        expected_inflated: usize,
        rgb_len: usize,
    }

    enum IdatBytes<'a> {
        Empty,
        Single(&'a [u8]),
        Multi(Vec<u8>),
    }

    let mut ihdr: Option<Ihdr> = None;
    let mut plte: Option<&[u8]> = None;
    let mut idat = IdatBytes::Empty;
    let mut seen_iend = false;

    let mut pos = 8usize;
    while pos < bytes.len() {
        if pos + 12 > bytes.len() {
            return Err("truncated PNG chunk header".to_owned());
        }
        let len = u32::from_be_bytes([
            bytes[pos],
            bytes[pos + 1],
            bytes[pos + 2],
            bytes[pos + 3],
        ]) as usize;
        let chunk_type = [bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]];
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(len)
            .ok_or_else(|| "PNG chunk length overflow".to_owned())?;
        let crc_end = data_end
            .checked_add(4)
            .ok_or_else(|| "PNG chunk CRC overflow".to_owned())?;
        if crc_end > bytes.len() {
            return Err("truncated PNG chunk payload".to_owned());
        }
        let data = &bytes[data_start..data_end];
        let stored_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);

        if matches!(&chunk_type, b"IHDR" | b"PLTE" | b"IDAT" | b"IEND") {
            let computed_crc = crc32_slices(&[&chunk_type, data]);
            if stored_crc != computed_crc {
                return Err(format!(
                    "PNG CRC-32 mismatch in {} chunk",
                    String::from_utf8_lossy(&chunk_type)
                ));
            }
        }

        match &chunk_type {
            b"IHDR" => {
                if ihdr.is_some() || pos != 8 {
                    return Err("duplicate or misplaced PNG IHDR chunk".to_owned());
                }
                if len != 13 {
                    return Err(format!("invalid PNG IHDR length {len} (expected 13)"));
                }
                let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let bit_depth = data[8];
                let color_type = data[9];
                let compression = data[10];
                let filter_method = data[11];
                let interlace = data[12];

                if width == 0
                    || height == 0
                    || width > MAX_PNG_DIMENSION
                    || height > MAX_PNG_DIMENSION
                {
                    return Err(format!(
                        "PNG dimensions {width}x{height} out of supported range (1..={MAX_PNG_DIMENSION})"
                    ));
                }
                if compression != 0 {
                    return Err(format!("unsupported PNG compression method {compression}"));
                }
                if filter_method != 0 {
                    return Err(format!("unsupported PNG filter method {filter_method}"));
                }
                if interlace != 0 {
                    return Err(format!(
                        "unsupported PNG interlace method {interlace} (only non-interlaced PNGs are decoded in-process)"
                    ));
                }
                if bit_depth != 8 {
                    return Err(format!(
                        "unsupported PNG bit depth {bit_depth} (only 8-bit PNGs are decoded in-process)"
                    ));
                }

                let bpp: usize = match color_type {
                    0 => 1, // Grayscale
                    2 => 3, // RGB
                    3 => 1, // Indexed palette
                    4 => 2, // Grayscale + Alpha
                    6 => 4, // RGBA
                    other => {
                        return Err(format!("unsupported PNG color type {other}"));
                    }
                };

                let w_usize = width as usize;
                let h_usize = height as usize;
                let row_bytes = w_usize
                    .checked_mul(bpp)
                    .ok_or_else(|| "PNG row byte size overflow".to_owned())?;
                let expected_inflated = row_bytes
                    .checked_add(1)
                    .and_then(|stride| stride.checked_mul(h_usize))
                    .ok_or_else(|| "PNG scanline buffer size overflow".to_owned())?;
                let rgb_len = w_usize
                    .checked_mul(h_usize)
                    .and_then(|px| px.checked_mul(3))
                    .ok_or_else(|| "PNG RGB24 buffer size overflow".to_owned())?;

                if rgb_len > MAX_PNG_DECODED_BYTES || expected_inflated > MAX_PNG_DECODED_BYTES {
                    return Err(format!(
                        "PNG decoded buffer exceeds limit ({MAX_PNG_DECODED_BYTES} bytes) for {width}x{height}"
                    ));
                }

                ihdr = Some(Ihdr {
                    width,
                    height,
                    color_type,
                    bpp,
                    row_bytes,
                    expected_inflated,
                    rgb_len,
                });
            }
            b"PLTE" => {
                if ihdr.is_none() {
                    return Err("PNG PLTE chunk before IHDR".to_owned());
                }
                if len == 0 || len > 256 * 3 || !len.is_multiple_of(3) {
                    return Err(format!("invalid PNG PLTE chunk length {len}"));
                }
                plte = Some(data);
            }
            b"IDAT" => {
                if ihdr.is_none() {
                    return Err("PNG IDAT chunk before IHDR".to_owned());
                }
                match idat {
                    IdatBytes::Empty => idat = IdatBytes::Single(data),
                    IdatBytes::Single(first) => {
                        let mut combined = Vec::with_capacity(first.len() + data.len());
                        combined.extend_from_slice(first);
                        combined.extend_from_slice(data);
                        idat = IdatBytes::Multi(combined);
                    }
                    IdatBytes::Multi(ref mut combined) => {
                        combined.extend_from_slice(data);
                    }
                }
            }
            b"IEND" => {
                if len != 0 {
                    return Err(format!("invalid PNG IEND chunk length {len}"));
                }
                seen_iend = true;
                break;
            }
            _ => {}
        }

        pos = crc_end;
    }

    let ihdr = ihdr.ok_or_else(|| "missing PNG IHDR chunk".to_owned())?;
    if !seen_iend {
        return Err("truncated PNG: missing IEND chunk".to_owned());
    }
    if ihdr.color_type == 3 && plte.is_none() {
        return Err("indexed PNG (color type 3) missing PLTE palette chunk".to_owned());
    }

    let idat_slice: &[u8] = match &idat {
        IdatBytes::Empty => return Err("missing PNG IDAT image data".to_owned()),
        IdatBytes::Single(slice) => slice,
        IdatBytes::Multi(vec) => vec.as_slice(),
    };

    let inflated = inflate_zlib_bounded(idat_slice, ihdr.expected_inflated)?;
    if inflated.len() != ihdr.expected_inflated {
        return Err(format!(
            "PNG inflated data size mismatch: expected {} bytes, got {}",
            ihdr.expected_inflated,
            inflated.len()
        ));
    }

    let mut rgb = Vec::with_capacity(ihdr.rgb_len);
    let mut prev_row = vec![0u8; ihdr.row_bytes];
    let mut cur_row = vec![0u8; ihdr.row_bytes];
    let stride = 1 + ihdr.row_bytes;
    let bpp = ihdr.bpp;

    for y in 0..(ihdr.height as usize) {
        let row_start = y * stride;
        let filter_type = inflated[row_start];
        let filt = &inflated[row_start + 1..row_start + stride];

        match filter_type {
            0 => cur_row.copy_from_slice(filt),
            1 => {
                for x in 0..ihdr.row_bytes {
                    let a = if x >= bpp { cur_row[x - bpp] } else { 0 };
                    cur_row[x] = filt[x].wrapping_add(a);
                }
            }
            2 => {
                for x in 0..ihdr.row_bytes {
                    cur_row[x] = filt[x].wrapping_add(prev_row[x]);
                }
            }
            3 => {
                for x in 0..ihdr.row_bytes {
                    let a = if x >= bpp { cur_row[x - bpp] } else { 0 };
                    let b = prev_row[x];
                    let avg = ((u16::from(a) + u16::from(b)) >> 1) as u8;
                    cur_row[x] = filt[x].wrapping_add(avg);
                }
            }
            4 => {
                for x in 0..ihdr.row_bytes {
                    let a = if x >= bpp { cur_row[x - bpp] } else { 0 };
                    let b = prev_row[x];
                    let c = if x >= bpp { prev_row[x - bpp] } else { 0 };
                    cur_row[x] = filt[x].wrapping_add(paeth_predictor(a, b, c));
                }
            }
            other => {
                return Err(format!("unsupported PNG scanline filter type {other}"));
            }
        }

        match ihdr.color_type {
            0 => {
                for &g in &cur_row {
                    rgb.extend_from_slice(&[g, g, g]);
                }
            }
            2 => {
                rgb.extend_from_slice(&cur_row);
            }
            3 => {
                let palette = plte.expect("validated PLTE presence above");
                for &idx in &cur_row {
                    let offset = usize::from(idx) * 3;
                    if offset + 3 > palette.len() {
                        return Err(format!(
                            "PNG palette index {idx} out of range (palette has {} entries)",
                            palette.len() / 3
                        ));
                    }
                    rgb.extend_from_slice(&palette[offset..offset + 3]);
                }
            }
            4 => {
                for px in cur_row.as_chunks::<2>().0 {
                    let g = px[0];
                    rgb.extend_from_slice(&[g, g, g]);
                }
            }
            6 => {
                for px in cur_row.as_chunks::<4>().0 {
                    rgb.extend_from_slice(&px[0..3]);
                }
            }
            _ => unreachable!("validated color type above"),
        }

        std::mem::swap(&mut prev_row, &mut cur_row);
    }

    Ok((ihdr.width, ihdr.height, rgb))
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
        let t = Instant::now();
        let (sized, gray, luma, dominant_color, motion, changed_pct) =
            self.compute_physics(img, opts);
        let physics = t.elapsed();

        // `sized` is already downscaled; clear `width` so ladder does not double-resize.
        let encode_opts = DisplayCaptureOptions {
            width: None,
            mode: opts.mode,
            compression: opts.compression,
        };
        let encoded = encode_display_with_ladder(adapter, &sized, encode_opts, prefer_jpeg);
        if std::env::var_os("S2_DISPLAY_TIMING").is_some() {
            eprintln!(
                "frame us: physics={} encode={} bytes={}",
                physics.as_micros(),
                (t.elapsed() - physics).as_micros(),
                encoded.bytes.len()
            );
        }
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
                let paced = session
                    .as_mut()
                    .is_some_and(|s| s.start_paced(target_interval));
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

                    if worker_stop.load(Ordering::Relaxed) {
                        break;
                    }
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

                    if paced && session.is_some() {
                        continue;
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
    fn modest_downscales_match_rounded_box_average_including_odd_edges() {
        for w in 2..=17u32 {
            for h in 1..=13u32 {
                let src: Vec<_> = (0..w * h * 3).map(|i| (i * 151) as u8).collect();
                for width in w.div_ceil(2)..w {
                    let (dw, dh, out) = resize_rgb_aspect(&src, w, h, width);
                    let mut reference = Vec::new();
                    for y in 0..dh {
                        for x in 0..dw {
                            let mut sums = [0; 3];
                            let mut count = 0;
                            for sy in y * h / dh..(y + 1) * h / dh {
                                for sx in x * w / dw..(x + 1) * w / dw {
                                    for (k, sum) in sums.iter_mut().enumerate() {
                                        *sum += u32::from(src[((sy * w + sx) * 3) as usize + k]);
                                    }
                                    count += 1;
                                }
                            }
                            reference.extend(sums.map(|v| ((v + count / 2) / count) as u8));
                        }
                    }
                    assert_eq!(out, reference, "{w} x {h} at {width}");
                }
            }
        }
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

    /// Test helper: applies a per-row PNG filter (`0..=4`) to raw pixel bytes.
    fn apply_png_row_filters(
        width: u32,
        height: u32,
        bpp: usize,
        pixels: &[u8],
        filters: &[u8],
    ) -> Vec<u8> {
        let row_bytes = (width as usize) * bpp;
        let mut out = Vec::with_capacity((height as usize) * (1 + row_bytes));
        for y in 0..(height as usize) {
            let f = filters[y % filters.len()];
            out.push(f);
            let cur = &pixels[y * row_bytes..(y + 1) * row_bytes];
            let prev = if y > 0 {
                Some(&pixels[(y - 1) * row_bytes..y * row_bytes])
            } else {
                None
            };
            for x in 0..row_bytes {
                let raw = cur[x];
                let a = if x >= bpp { cur[x - bpp] } else { 0 };
                let b = prev.map_or(0, |p| p[x]);
                let c = if x >= bpp {
                    prev.map_or(0, |p| p[x - bpp])
                } else {
                    0
                };
                let filtered = match f {
                    0 => raw,
                    1 => raw.wrapping_sub(a),
                    2 => raw.wrapping_sub(b),
                    3 => raw.wrapping_sub(((u16::from(a) + u16::from(b)) >> 1) as u8),
                    4 => raw.wrapping_sub(paeth_predictor(a, b, c)),
                    other => panic!("invalid test filter {other}"),
                };
                out.push(filtered);
            }
        }
        out
    }

    /// Test helper: builds a PNG from explicit IHDR fields, optional PLTE, ancillary chunk,
    /// and an arbitrary list of IDAT chunk slices.
    fn build_custom_png(
        width: u32,
        height: u32,
        bit_depth: u8,
        color_type: u8,
        interlace: u8,
        plte: Option<&[u8]>,
        idat_chunks: &[&[u8]],
    ) -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(&PNG_SIGNATURE);
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = bit_depth;
        ihdr[9] = color_type;
        ihdr[10] = 0;
        ihdr[11] = 0;
        ihdr[12] = interlace;
        push_png_chunk(&mut png, *b"IHDR", &ihdr);
        if let Some(palette) = plte {
            push_png_chunk(&mut png, *b"PLTE", palette);
        }
        // Ancillary chunk to verify clean skipping.
        push_png_chunk(&mut png, *b"tEXt", b"Software\0s2-test");
        for chunk in idat_chunks {
            push_png_chunk(&mut png, *b"IDAT", chunk);
        }
        push_png_chunk(&mut png, *b"IEND", &[]);
        png
    }

    /// Test helper: computes canonical RFC-1951 Huffman `(code, len)` pairs from bit lengths.
    fn canonical_codes_from_lengths(lengths: &[u8]) -> Vec<(u32, u32)> {
        let mut bl_count = [0u32; 16];
        for &l in lengths {
            if l > 0 {
                bl_count[usize::from(l)] += 1;
            }
        }
        let mut next_code = [0u32; 16];
        let mut code = 0u32;
        for bits in 1..=15 {
            code = (code + bl_count[bits - 1]) << 1;
            next_code[bits] = code;
        }
        lengths
            .iter()
            .map(|&l| {
                if l == 0 {
                    (0, 0)
                } else {
                    let c = next_code[usize::from(l)];
                    next_code[usize::from(l)] += 1;
                    (c, u32::from(l))
                }
            })
            .collect()
    }

    /// Test helper: encodes a genuine RFC-1951 `BTYPE=2` dynamic Huffman zlib stream using
    /// custom lit/len lengths (including 11-bit codes to exercise the slow canonical path),
    /// RLE code-length symbols (16/17/18), and optional LZ77 back-references.
    fn encode_zlib_dynamic_huffman(
        raw: &[u8],
        lit_lengths: &[u8],
        dist_lengths: &[u8],
        use_lz77: bool,
    ) -> Vec<u8> {
        let hlit = lit_lengths.len();
        let hdist = dist_lengths.len();
        assert!((257..=286).contains(&hlit));
        assert!((1..=32).contains(&hdist));

        // Combine lit_lengths + dist_lengths and RLE-encode using code-length symbols 0..=18.
        let mut combined = Vec::with_capacity(hlit + hdist);
        combined.extend_from_slice(lit_lengths);
        combined.extend_from_slice(dist_lengths);

        let mut cl_tokens: Vec<(u16, u32, u32)> = Vec::new(); // (sym, extra_val, extra_bits)
        let mut i = 0usize;
        while i < combined.len() {
            let v = combined[i];
            let mut run = 1usize;
            while i + run < combined.len() && combined[i + run] == v {
                run += 1;
            }
            let run_len = run;
            if v == 0 {
                while run >= 11 {
                    let chunk = run.min(138);
                    cl_tokens.push((18, (chunk - 11) as u32, 7));
                    run -= chunk;
                }
                if run >= 3 {
                    cl_tokens.push((17, (run - 3) as u32, 3));
                    run = 0;
                }
                while run > 0 {
                    cl_tokens.push((0, 0, 0));
                    run -= 1;
                }
            } else {
                cl_tokens.push((u16::from(v), 0, 0));
                run -= 1;
                while run >= 3 {
                    let chunk = run.min(6);
                    cl_tokens.push((16, (chunk - 3) as u32, 2));
                    run -= chunk;
                }
                while run > 0 {
                    cl_tokens.push((u16::from(v), 0, 0));
                    run -= 1;
                }
            }
            i += run_len;
        }

        // Assign flat 5-bit lengths to all 19 code-length symbols (valid canonical prefix code).
        let cl_lengths = [5u8; 19];
        let cl_codes = canonical_codes_from_lengths(&cl_lengths);
        let lit_codes = canonical_codes_from_lengths(lit_lengths);
        let dist_codes = canonical_codes_from_lengths(dist_lengths);

        let mut bw = BitWriter::with_capacity(raw.len() + 64);
        // BFINAL=1, BTYPE=10 (dynamic Huffman) -> 0b101
        bw.write_lsb(0b101, 3);
        bw.write_lsb((hlit - 257) as u32, 5);
        bw.write_lsb((hdist - 1) as u32, 5);
        bw.write_lsb((19 - 4) as u32, 4); // HCLEN=19
        for &idx in &CODE_LEN_ORDER {
            bw.write_lsb(u32::from(cl_lengths[idx]), 3);
        }
        for &(sym, extra_val, extra_bits) in &cl_tokens {
            let (code, bits) = cl_codes[usize::from(sym)];
            bw.write_huffman_msb(code, bits);
            if extra_bits > 0 {
                bw.write_lsb(extra_val, extra_bits);
            }
        }

        // Encode payload bytes, optionally emitting LZ77 matches when enabled.
        let mut pos = 0usize;
        while pos < raw.len() {
            let mut matched = false;
            if use_lz77 && pos >= 4 && pos + 3 <= raw.len() {
                // Search up to 32 bytes back for a match of length 3..=10.
                let max_d = pos.min(32);
                for dist in 1..=max_d {
                    let mut m = 0usize;
                    while m < 10 && pos + m < raw.len() && raw[pos - dist + m] == raw[pos + m] {
                        m += 1;
                    }
                    if m >= 3 {
                        let len_idx = LEN_BASE[..28]
                            .partition_point(|&b| b <= m as u16)
                            .saturating_sub(1);
                        let len_sym = 257 + len_idx;
                        let dist_idx = DIST_BASE
                            .partition_point(|&b| b <= dist as u16)
                            .saturating_sub(1);
                        if len_sym < lit_codes.len()
                            && lit_codes[len_sym].1 > 0
                            && dist_idx < dist_codes.len()
                            && dist_codes[dist_idx].1 > 0
                        {
                            let (lc, lb) = lit_codes[len_sym];
                            bw.write_huffman_msb(lc, lb);
                            let le = u32::from(LEN_EXTRA[len_idx]);
                            if le > 0 {
                                bw.write_lsb(u32::from(m as u16 - LEN_BASE[len_idx]), le);
                            }
                            let (dc, db) = dist_codes[dist_idx];
                            bw.write_huffman_msb(dc, db);
                            let de = u32::from(DIST_EXTRA[dist_idx]);
                            if de > 0 {
                                bw.write_lsb(u32::from(dist as u16 - DIST_BASE[dist_idx]), de);
                            }
                            pos += m;
                            matched = true;
                            break;
                        }
                    }
                }
            }
            if !matched {
                let (c, b) = lit_codes[usize::from(raw[pos])];
                assert!(b > 0, "missing Huffman code for literal {}", raw[pos]);
                bw.write_huffman_msb(c, b);
                pos += 1;
            }
        }

        // End of block (256).
        let (eob_c, eob_b) = lit_codes[256];
        bw.write_huffman_msb(eob_c, eob_b);
        let deflated = bw.finish();

        let mut z = Vec::with_capacity(2 + deflated.len() + 4);
        z.push(0x78);
        z.push(0x9C);
        z.extend_from_slice(&deflated);
        z.extend_from_slice(&adler32(raw).to_be_bytes());
        z
    }

    #[test]
    fn decode_png_rgb24_roundtrips_stored_fixed_rgb_and_gray() {
        let w = 130u32;
        let h = 190u32; // > 65535 raw bytes -> exercises multi-block stored deflate!
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                rgb.push(((x * 3 + y) & 0xFF) as u8);
                rgb.push(((y * 5 + x / 2) & 0xFF) as u8);
                rgb.push(((x ^ y) & 0xFF) as u8);
            }
        }

        // Stored RGB PNG (BTYPE=0)
        let stored_png = encode_png_rgb(w, h, &rgb);
        let (dw, dh, decoded) = decode_png_rgb24(&stored_png).expect("decode stored RGB PNG");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(decoded, rgb);

        // Fixed Huffman + Sub filter RGB PNG (BTYPE=1)
        let deflate_png = encode_png_deflate_rgb(w, h, &rgb);
        let (dw, dh, decoded) = decode_png_rgb24(&deflate_png).expect("decode deflate RGB PNG");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(decoded, rgb);

        // Fixed Huffman + Sub filter Grayscale PNG (color type 0 -> replicated to RGB)
        let gray = rgb_to_gray(&rgb);
        let gray_png = encode_png_deflate_gray(w, h, &gray);
        let (dw, dh, decoded_gray_rgb) =
            decode_png_rgb24(&gray_png).expect("decode deflate gray PNG");
        assert_eq!((dw, dh), (w, h));
        let expected_gray_rgb: Vec<u8> = gray.iter().flat_map(|&g| [g, g, g]).collect();
        assert_eq!(decoded_gray_rgb, expected_gray_rgb);
    }

    #[test]
    fn decode_png_rgb24_all_five_filters_color_types_and_multi_idat() {
        let w = 7u32;
        let h = 5u32;
        let all_filters = [0u8, 1, 2, 3, 4]; // None, Sub, Up, Average, Paeth

        // 1. RGBA (color type 6) across 3 split IDAT chunks
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        let mut expected_rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 37 + y * 53) & 0xFF) as u8;
                let g = ((x * 71 + y * 19 + 40) & 0xFF) as u8;
                let b = ((x * 13 + y * 97 + 120) & 0xFF) as u8;
                let a = ((x * 41 + y * 29) & 0xFF) as u8;
                rgba.extend_from_slice(&[r, g, b, a]);
                expected_rgb.extend_from_slice(&[r, g, b]);
            }
        }
        let filtered_rgba = apply_png_row_filters(w, h, 4, &rgba, &all_filters);
        let zlib_rgba = encode_zlib_deflate_fixed(&filtered_rgba);
        let split1 = zlib_rgba.len() / 3;
        let split2 = (zlib_rgba.len() * 2) / 3;
        let png_rgba = build_custom_png(
            w,
            h,
            8,
            6,
            0,
            None,
            &[
                &zlib_rgba[..split1],
                &zlib_rgba[split1..split2],
                &zlib_rgba[split2..],
            ],
        );
        let (dw, dh, dec) = decode_png_rgb24(&png_rgba).expect("decode RGBA multi-IDAT PNG");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(dec, expected_rgb);

        // 2. Grayscale + Alpha (color type 4) with all 5 filters
        let mut ga = Vec::with_capacity((w * h * 2) as usize);
        let mut expected_ga_rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let g = ((x * 29 + y * 43 + 7) & 0xFF) as u8;
                let a = ((x * 17 + y * 61) & 0xFF) as u8;
                ga.extend_from_slice(&[g, a]);
                expected_ga_rgb.extend_from_slice(&[g, g, g]);
            }
        }
        let filtered_ga = apply_png_row_filters(w, h, 2, &ga, &all_filters);
        let zlib_ga = encode_zlib_stored(&filtered_ga);
        let png_ga = build_custom_png(w, h, 8, 4, 0, None, &[&zlib_ga]);
        let (dw, dh, dec) = decode_png_rgb24(&png_ga).expect("decode GrayAlpha PNG");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(dec, expected_ga_rgb);

        // 3. Indexed palette (color type 3) with PLTE and all 5 filters
        let palette: [u8; 12] = [
            255, 0, 0, // 0: red
            0, 255, 0, // 1: green
            0, 0, 255, // 2: blue
            240, 200, 10, // 3: gold
        ];
        let mut indices = Vec::with_capacity((w * h) as usize);
        let mut expected_pal_rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let idx = ((x + y * 2) % 4) as u8;
                indices.push(idx);
                let o = usize::from(idx) * 3;
                expected_pal_rgb.extend_from_slice(&palette[o..o + 3]);
            }
        }
        let filtered_pal = apply_png_row_filters(w, h, 1, &indices, &all_filters);
        let zlib_pal = encode_zlib_deflate_fixed(&filtered_pal);
        let png_pal = build_custom_png(w, h, 8, 3, 0, Some(&palette), &[&zlib_pal]);
        let (dw, dh, dec) = decode_png_rgb24(&png_pal).expect("decode Indexed PLTE PNG");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(dec, expected_pal_rgb);
    }

    #[test]
    fn decode_png_rgb24_decodes_dynamic_huffman_btype2_fast_and_slow_paths() {
        let w = 16u32;
        let h = 10u32;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        let mut expected_rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                // Mix repeated runs (for LZ77 RLE + overlapping backrefs) and gradients.
                let (r, g, b, a) = if x < 8 && y < 5 {
                    (42, 128, 210, 255)
                } else {
                    (
                        ((x * 19 + y * 31) & 0xFF) as u8,
                        ((x * 7 + y * 53) & 0xFF) as u8,
                        (((x * 23) ^ (y * 11)) & 0xFF) as u8,
                        255,
                    )
                };
                rgba.extend_from_slice(&[r, g, b, a]);
                expected_rgb.extend_from_slice(&[r, g, b]);
            }
        }

        // Exercise Up, Average, Paeth, Sub, and None filters inside a BTYPE=2 dynamic block!
        let filters = [2u8, 3, 4, 1, 0];
        let filtered = apply_png_row_filters(w, h, 4, &rgba, &filters);

        // Custom dynamic literal/length code lengths:
        // - 0..=127: 8 bits (128 * 2^-8 = 0.5)
        // - 128..=255: 9 bits (128 * 2^-9 = 0.25)
        // - 256..=271: 11 bits (16 * 2^-11 = 1/128; forces slow 10..=15-bit canonical decoder!)
        // Total Kraft sum = 0.5 + 0.25 + 1/128 <= 1.0 -> valid canonical prefix tree!
        let mut lit_lengths = vec![0u8; 272];
        lit_lengths[0..=127].fill(8);
        lit_lengths[128..=255].fill(9);
        lit_lengths[256..=271].fill(11);
        let dist_lengths = vec![4u8; 16]; // covers distances 1..=256

        let zlib_dyn = encode_zlib_dynamic_huffman(&filtered, &lit_lengths, &dist_lengths, true);
        // Verify the generated stream truly starts with a BTYPE=2 dynamic block!
        assert_eq!((zlib_dyn[2] >> 1) & 0b11, 2);

        let png_dyn = build_custom_png(w, h, 8, 6, 0, None, &[&zlib_dyn]);
        let (dw, dh, decoded) = decode_png_rgb24(&png_dyn).expect("decode dynamic Huffman RGBA PNG");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(decoded, expected_rgb);

        // Also test a dynamic block with an empty distance tree (HDIST=1, length=0; valid per RFC 1951
        // when no LZ77 back-references are emitted) and a single-symbol distance tree (length=1).
        let tiny_rgb = vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
        let tiny_filt = apply_png_row_filters(2, 2, 3, &tiny_rgb, &[0, 4]);
        let zlib_empty_dist = encode_zlib_dynamic_huffman(&tiny_filt, &lit_lengths, &[0u8], false);
        let png_empty_dist = build_custom_png(2, 2, 8, 2, 0, None, &[&zlib_empty_dist]);
        let (dw, dh, dec) =
            decode_png_rgb24(&png_empty_dist).expect("decode dynamic PNG with empty dist tree");
        assert_eq!((dw, dh), (2, 2));
        assert_eq!(dec, tiny_rgb);

        let zlib_single_dist =
            encode_zlib_dynamic_huffman(&tiny_filt, &lit_lengths, &[1u8], true);
        let png_single_dist = build_custom_png(2, 2, 8, 2, 0, None, &[&zlib_single_dist]);
        let (dw, dh, dec) =
            decode_png_rgb24(&png_single_dist).expect("decode dynamic PNG with 1-sym dist tree");
        assert_eq!((dw, dh), (2, 2));
        assert_eq!(dec, tiny_rgb);
    }

    #[test]
    fn decode_png_rgb24_rejects_invalid_truncated_unsupported_and_zip_bomb() {
        // Invalid signature
        assert!(decode_png_rgb24(b"not a png").is_err());

        // Truncated valid PNG
        let valid = encode_png_rgb(4, 4, &[128u8; 4 * 4 * 3]);
        assert!(decode_png_rgb24(&valid[..valid.len() - 6]).is_err());

        // Corrupted CRC inside IDAT
        let mut bad_crc = valid.clone();
        let mid = bad_crc.len() / 2;
        bad_crc[mid] ^= 0xFF;
        assert!(decode_png_rgb24(&bad_crc).is_err());

        // Zero / oversized dimensions (> 16384 or decoded buffer > 64 MiB)
        let dummy_z = encode_zlib_stored(&[0, 0, 0, 0]);
        assert!(build_custom_png(0, 4, 8, 2, 0, None, &[&dummy_z]).len() > 8);
        assert!(decode_png_rgb24(&build_custom_png(0, 4, 8, 2, 0, None, &[&dummy_z])).is_err());
        assert!(
            decode_png_rgb24(&build_custom_png(16_385, 1, 8, 2, 0, None, &[&dummy_z])).is_err()
        );
        assert!(
            decode_png_rgb24(&build_custom_png(8_192, 8_192, 8, 2, 0, None, &[&dummy_z])).is_err()
        );

        // Unsupported 16-bit depth and Adam7 interlace return descriptive errors
        let err_16bit = decode_png_rgb24(&build_custom_png(2, 2, 16, 2, 0, None, &[&dummy_z]))
            .expect_err("16-bit PNG should be rejected");
        assert!(err_16bit.contains("bit depth"));

        let err_interlace =
            decode_png_rgb24(&build_custom_png(2, 2, 8, 2, 1, None, &[&dummy_z]))
                .expect_err("Adam7 interlaced PNG should be rejected");
        assert!(err_interlace.contains("interlace"));

        // Indexed PNG missing PLTE
        assert!(decode_png_rgb24(&build_custom_png(2, 2, 8, 3, 0, None, &[&dummy_z])).is_err());

        // Zip bomb: 1x1 RGB PNG expects 4 inflated bytes, but IDAT inflates to 64 KiB of zeros
        let bomb_zlib = encode_zlib_deflate_fixed(&vec![0u8; 65_536]);
        let bomb_png = build_custom_png(1, 1, 8, 2, 0, None, &[&bomb_zlib]);
        let bomb_err = decode_png_rgb24(&bomb_png).expect_err("zip bomb must be bounded");
        assert!(bomb_err.contains("limit"));
    }

    #[test]
    fn decode_png_rgb24_decodes_real_libz_dynamic_huffman_rgba_png() {
        // Real C `zlib` level-9 (BTYPE=2 dynamic Huffman, CMF=0x78, FLG=0xDA) stream of a
        // 16x16 RGBA image using all 5 PNG scanline filters (row y uses filter `y % 5`).
        const LIBZ_BTYPE2_IDAT: &[u8] = &[
            0x78, 0xda, 0x65, 0x92, 0x4b, 0x68, 0x13, 0x51, 0x14, 0x86, 0xef, 0x64, 0x32, 0x1d,
            0x33, 0x63, 0x52, 0xe2, 0x58, 0x92, 0xa1, 0x64, 0xa8, 0xd6, 0x17, 0x41, 0x91, 0x28,
            0xf8, 0x20, 0x11, 0x84, 0x56, 0xd1, 0x6a, 0x75, 0x61, 0x15, 0x13, 0xac, 0x51, 0xa1,
            0x15, 0xdf, 0xd8, 0x85, 0x59, 0x68, 0x9c, 0x3b, 0x0b, 0x51, 0xe8, 0x42, 0x97, 0x96,
            0x6c, 0x74, 0xa9, 0x3b, 0xdd, 0x45, 0x21, 0x82, 0x2e, 0x5c, 0xe8, 0x46, 0x14, 0xdc,
            0xc4, 0x9d, 0x45, 0xc4, 0xd7, 0x42, 0xdb, 0x90, 0xc4, 0xe9, 0xf1, 0xbf, 0x99, 0xab,
            0x0d, 0x48, 0x08, 0xf9, 0xe6, 0xcf, 0x61, 0xce, 0xdc, 0x6f, 0x7e, 0xc6, 0x18, 0xe3,
            0x71, 0xa6, 0xd2, 0x4a, 0xd6, 0x43, 0x9b, 0x59, 0x84, 0x0f, 0x3b, 0x4b, 0xe9, 0xb0,
            0xd3, 0x4b, 0x93, 0xce, 0x32, 0x5e, 0x72, 0xfa, 0xe8, 0x56, 0x2e, 0x49, 0x33, 0xb9,
            0x7e, 0xfe, 0x30, 0xe7, 0xd0, 0xd3, 0xdc, 0x0a, 0x7a, 0x5d, 0x58, 0xc5, 0x3f, 0x14,
            0xd6, 0xd2, 0xf7, 0x42, 0x9a, 0xa8, 0xb0, 0x81, 0x2b, 0x9a, 0xa5, 0x53, 0x9c, 0xf9,
            0x0c, 0x5f, 0x2f, 0xce, 0xa2, 0x6e, 0xdc, 0xe9, 0x62, 0x91, 0x3b, 0x51, 0xb0, 0x1f,
            0x30, 0x03, 0x3b, 0x5d, 0x8c, 0x3c, 0x84, 0x1b, 0x30, 0xcd, 0x8a, 0x78, 0xf8, 0x75,
            0x35, 0xab, 0x09, 0x6e, 0x80, 0x9b, 0xee, 0x62, 0xde, 0xe8, 0xca, 0x23, 0xff, 0xe5,
            0xaa, 0xb1, 0x26, 0xa6, 0x98, 0x86, 0xe6, 0x9a, 0x46, 0x98, 0x99, 0x46, 0xaf, 0x67,
            0xda, 0x06, 0x38, 0x0a, 0xfe, 0xea, 0x99, 0xc6, 0x0f, 0xd7, 0xb4, 0x43, 0x60, 0x1f,
            0xfc, 0x1b, 0x79, 0x82, 0xe1, 0xda, 0x0b, 0xe6, 0x97, 0xb3, 0x69, 0x43, 0xf7, 0xc2,
            0x9d, 0xcd, 0x4c, 0x65, 0x1a, 0x6b, 0x7b, 0x1a, 0x13, 0x9b, 0xdb, 0x60, 0x15, 0x2c,
            0xf2, 0x50, 0xb0, 0x99, 0xa9, 0x60, 0x91, 0x8b, 0xcd, 0x6d, 0x39, 0xdf, 0xc0, 0x11,
            0xda, 0x2e, 0xb3, 0x8b, 0x83, 0x94, 0x2e, 0x0e, 0xf0, 0x6c, 0x71, 0x35, 0xed, 0x2f,
            0xa6, 0x69, 0xbc, 0xbc, 0x91, 0x5f, 0x2c, 0xaf, 0x27, 0xb7, 0x9c, 0xa1, 0x3b, 0xe5,
            0x2d, 0xfc, 0x7e, 0x25, 0x4b, 0x8f, 0x2b, 0xdb, 0xe8, 0x45, 0x65, 0x07, 0x7f, 0x57,
            0x09, 0xd1, 0x6c, 0x55, 0xa7, 0xf9, 0x6a, 0x98, 0xeb, 0xd5, 0x08, 0x25, 0xab, 0x31,
            0x52, 0x9c, 0xa9, 0x34, 0xde, 0x02, 0x41, 0x8c, 0x0a, 0x31, 0xb8, 0xab, 0xa3, 0x82,
            0x09, 0x6c, 0x61, 0x83, 0x0e, 0xa9, 0x3f, 0xc1, 0x04, 0x16, 0xf9, 0x7b, 0x48, 0x55,
            0xbd, 0x60, 0x5e, 0xe4, 0xba, 0x17, 0x0a, 0xe4, 0x45, 0xf0, 0xa8, 0x26, 0x1e, 0xaf,
            0x0f, 0x9c, 0x00, 0xdb, 0xe0, 0x2f, 0xe0, 0xd9, 0x2e, 0xa9, 0x38, 0x82, 0xa5, 0x79,
            0x8b, 0xf3, 0xfd, 0x9d, 0x79, 0x35, 0x71, 0x64, 0x80, 0x9b, 0x46, 0x8f, 0x14, 0x33,
            0x0f, 0x49, 0x42, 0xd8, 0x02, 0xd8, 0x67, 0x9d, 0xdc, 0x9e, 0x03, 0x2f, 0x48, 0x91,
            0xc8, 0x6d, 0x0d, 0xf2, 0xc4, 0x7c, 0x90, 0x0b, 0x89, 0x90, 0xe4, 0x4b, 0x49, 0x62,
            0x83, 0xe0, 0xa6, 0x14, 0xe9, 0x07, 0xaf, 0x0d, 0xbd, 0xc0, 0xff, 0xc8, 0xf1, 0xb1,
            0xfc, 0x40, 0x76, 0x47, 0xa4, 0xef, 0xb1, 0x4d, 0xb5, 0xdd, 0x34, 0x54, 0xdb, 0x45,
            0x63, 0xb5, 0x9d, 0x7c, 0xa2, 0x76, 0x90, 0xae, 0xd4, 0x47, 0xe8, 0x66, 0x7d, 0x2f,
            0xbf, 0x5b, 0x1f, 0xa3, 0x07, 0xf5, 0x43, 0xf4, 0xa4, 0x75, 0x9c, 0xbf, 0x6a, 0x8d,
            0x53, 0xbd, 0x75, 0x94, 0xbe, 0xb5, 0x4e, 0xf3, 0x85, 0xe4, 0x29, 0xea, 0x4d, 0x9e,
            0xa4, 0x81, 0xe4, 0x79, 0x9e, 0x49, 0x9e, 0x23, 0x65, 0xeb, 0x9b, 0x51, 0x34, 0x51,
            0x91, 0x6d, 0x6b, 0x42, 0x92, 0x68, 0xa1, 0x02, 0x4e, 0x41, 0x52, 0x53, 0x36, 0x4f,
            0x91, 0xed, 0xb4, 0x65, 0x53, 0x17, 0xe7, 0x43, 0x9d, 0x23, 0xfc, 0x6b, 0x98, 0x90,
            0x97, 0x00, 0xdb, 0xe0, 0x4f, 0xe0, 0xcf, 0xe0, 0x06, 0xb8, 0x29, 0x9b, 0x27, 0xe4,
            0xfd, 0x9d, 0x0f, 0x64, 0xab, 0x83, 0x37, 0x32, 0xcf, 0x4c, 0x83, 0x20, 0x69, 0x49,
            0x20, 0x66, 0x46, 0x34, 0xaf, 0x2d, 0x9b, 0x17, 0x81, 0xd4, 0x79, 0x70, 0x03, 0xcc,
            0x90, 0xa7, 0xbc, 0xe9, 0x4e, 0x53, 0x55, 0xf0, 0x2f, 0xe4, 0x8a, 0x1b, 0x0e, 0x24,
            0x91, 0x6c, 0x5b, 0x8c, 0x69, 0x8e, 0x90, 0x47, 0x52, 0x92, 0xd8, 0x26, 0x72, 0x92,
            0x52, 0x5f, 0xba, 0x71, 0x4b, 0xed, 0x9a, 0xd7, 0x19, 0xdb, 0x97, 0x3a, 0xc3, 0x8f,
            0xa5, 0xce, 0xd2, 0x85, 0xd4, 0x25, 0xba, 0x9e, 0x3a, 0xc1, 0x6f, 0x67, 0x27, 0xe8,
            0x5e, 0x76, 0x92, 0x1e, 0x65, 0xaf, 0xf2, 0xe7, 0xd9, 0x6b, 0xf4, 0x36, 0x7f, 0x99,
            0x3e, 0xe6, 0xa7, 0xf8, 0x5c, 0xbe, 0x44, 0x3d, 0xf9, 0x3d, 0x94, 0x28, 0x8d, 0xf2,
            0x75, 0xa5, 0x03, 0xb4, 0xbd, 0x34, 0x44, 0x23, 0xa5, 0x61, 0xfe, 0x07, 0x56, 0xe6,
            0x2e, 0x76,
        ];
        assert_eq!((LIBZ_BTYPE2_IDAT[2] >> 1) & 0b11, 2);

        let png = build_custom_png(16, 16, 8, 6, 0, None, &[LIBZ_BTYPE2_IDAT]);
        let (w, h, decoded) =
            decode_png_rgb24(&png).expect("decode real libz BTYPE=2 RGBA PNG");
        assert_eq!((w, h), (16, 16));

        let mut expected = Vec::with_capacity(16 * 16 * 3);
        for y in 0..16u32 {
            for x in 0..16u32 {
                expected.push(((x * 17 + y * 5) & 255) as u8);
                expected.push(((y * 19 + (x / 4) * 30) & 255) as u8);
                expected.push((((x * 3) ^ (y * 7)) & 255) as u8);
            }
        }
        assert_eq!(decoded, expected);
    }
}
