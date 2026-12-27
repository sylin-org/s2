//! PNG chunk framing, stored and fixed-Huffman encoding, and bounded RGB24 decoding.

mod inflate;

use inflate::inflate_zlib_bounded;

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
fn crc32_slices(slices: &[&[u8]]) -> u32 {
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

const MAX_PNG_DIMENSION: u32 = 16_384;
const MAX_PNG_DECODED_BYTES: usize = 64 * 1024 * 1024;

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
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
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

#[cfg(test)]
pub(super) mod tests;
