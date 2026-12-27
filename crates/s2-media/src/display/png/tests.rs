use super::inflate::CODE_LEN_ORDER;
use super::*;
use crate::display::rgb_to_gray;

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
            assert!(
                self.pos < self.data.len(),
                "unexpected EOF in deflate bitstream"
            );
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
                    assert!(
                        dist >= 1 && dist <= out.len(),
                        "invalid back-reference dist {dist}"
                    );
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
pub(in crate::display) fn decode_and_verify_png(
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
            assert_eq!(
                u32::from_be_bytes(data[0..4].try_into().unwrap()),
                expected_w
            );
            assert_eq!(
                u32::from_be_bytes(data[4..8].try_into().unwrap()),
                expected_h
            );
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
                (
                    28 + (x / 16) as u8,
                    32 + (x / 16) as u8,
                    46 + (x / 12) as u8,
                )
            } else if y >= h - 10 {
                // Accent status bar
                (0, 122, 204)
            } else if x < 48 {
                // File explorer sidebar
                (37, 37, 38)
            } else if (y % 8 == 2 || y % 8 == 3) && x > 56 && x < 220 && ((x + y * 3) % 7 != 0) {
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
    let (dw, dh, decoded_gray_rgb) = decode_png_rgb24(&gray_png).expect("decode deflate gray PNG");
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

    let zlib_single_dist = encode_zlib_dynamic_huffman(&tiny_filt, &lit_lengths, &[1u8], true);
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
    assert!(decode_png_rgb24(&build_custom_png(16_385, 1, 8, 2, 0, None, &[&dummy_z])).is_err());
    assert!(decode_png_rgb24(&build_custom_png(8_192, 8_192, 8, 2, 0, None, &[&dummy_z])).is_err());

    // Unsupported 16-bit depth and Adam7 interlace return descriptive errors
    let err_16bit = decode_png_rgb24(&build_custom_png(2, 2, 16, 2, 0, None, &[&dummy_z]))
        .expect_err("16-bit PNG should be rejected");
    assert!(err_16bit.contains("bit depth"));

    let err_interlace = decode_png_rgb24(&build_custom_png(2, 2, 8, 2, 1, None, &[&dummy_z]))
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
        0x78, 0xda, 0x65, 0x92, 0x4b, 0x68, 0x13, 0x51, 0x14, 0x86, 0xef, 0x64, 0x32, 0x1d, 0x33,
        0x63, 0x52, 0xe2, 0x58, 0x92, 0xa1, 0x64, 0xa8, 0xd6, 0x17, 0x41, 0x91, 0x28, 0xf8, 0x20,
        0x11, 0x84, 0x56, 0xd1, 0x6a, 0x75, 0x61, 0x15, 0x13, 0xac, 0x51, 0xa1, 0x15, 0xdf, 0xd8,
        0x85, 0x59, 0x68, 0x9c, 0x3b, 0x0b, 0x51, 0xe8, 0x42, 0x97, 0x96, 0x6c, 0x74, 0xa9, 0x3b,
        0xdd, 0x45, 0x21, 0x82, 0x2e, 0x5c, 0xe8, 0x46, 0x14, 0xdc, 0xc4, 0x9d, 0x45, 0xc4, 0xd7,
        0x42, 0xdb, 0x90, 0xc4, 0xe9, 0xf1, 0xbf, 0x99, 0xab, 0x0d, 0x48, 0x08, 0xf9, 0xe6, 0xcf,
        0x61, 0xce, 0xdc, 0x6f, 0x7e, 0xc6, 0x18, 0xe3, 0x71, 0xa6, 0xd2, 0x4a, 0xd6, 0x43, 0x9b,
        0x59, 0x84, 0x0f, 0x3b, 0x4b, 0xe9, 0xb0, 0xd3, 0x4b, 0x93, 0xce, 0x32, 0x5e, 0x72, 0xfa,
        0xe8, 0x56, 0x2e, 0x49, 0x33, 0xb9, 0x7e, 0xfe, 0x30, 0xe7, 0xd0, 0xd3, 0xdc, 0x0a, 0x7a,
        0x5d, 0x58, 0xc5, 0x3f, 0x14, 0xd6, 0xd2, 0xf7, 0x42, 0x9a, 0xa8, 0xb0, 0x81, 0x2b, 0x9a,
        0xa5, 0x53, 0x9c, 0xf9, 0x0c, 0x5f, 0x2f, 0xce, 0xa2, 0x6e, 0xdc, 0xe9, 0x62, 0x91, 0x3b,
        0x51, 0xb0, 0x1f, 0x30, 0x03, 0x3b, 0x5d, 0x8c, 0x3c, 0x84, 0x1b, 0x30, 0xcd, 0x8a, 0x78,
        0xf8, 0x75, 0x35, 0xab, 0x09, 0x6e, 0x80, 0x9b, 0xee, 0x62, 0xde, 0xe8, 0xca, 0x23, 0xff,
        0xe5, 0xaa, 0xb1, 0x26, 0xa6, 0x98, 0x86, 0xe6, 0x9a, 0x46, 0x98, 0x99, 0x46, 0xaf, 0x67,
        0xda, 0x06, 0x38, 0x0a, 0xfe, 0xea, 0x99, 0xc6, 0x0f, 0xd7, 0xb4, 0x43, 0x60, 0x1f, 0xfc,
        0x1b, 0x79, 0x82, 0xe1, 0xda, 0x0b, 0xe6, 0x97, 0xb3, 0x69, 0x43, 0xf7, 0xc2, 0x9d, 0xcd,
        0x4c, 0x65, 0x1a, 0x6b, 0x7b, 0x1a, 0x13, 0x9b, 0xdb, 0x60, 0x15, 0x2c, 0xf2, 0x50, 0xb0,
        0x99, 0xa9, 0x60, 0x91, 0x8b, 0xcd, 0x6d, 0x39, 0xdf, 0xc0, 0x11, 0xda, 0x2e, 0xb3, 0x8b,
        0x83, 0x94, 0x2e, 0x0e, 0xf0, 0x6c, 0x71, 0x35, 0xed, 0x2f, 0xa6, 0x69, 0xbc, 0xbc, 0x91,
        0x5f, 0x2c, 0xaf, 0x27, 0xb7, 0x9c, 0xa1, 0x3b, 0xe5, 0x2d, 0xfc, 0x7e, 0x25, 0x4b, 0x8f,
        0x2b, 0xdb, 0xe8, 0x45, 0x65, 0x07, 0x7f, 0x57, 0x09, 0xd1, 0x6c, 0x55, 0xa7, 0xf9, 0x6a,
        0x98, 0xeb, 0xd5, 0x08, 0x25, 0xab, 0x31, 0x52, 0x9c, 0xa9, 0x34, 0xde, 0x02, 0x41, 0x8c,
        0x0a, 0x31, 0xb8, 0xab, 0xa3, 0x82, 0x09, 0x6c, 0x61, 0x83, 0x0e, 0xa9, 0x3f, 0xc1, 0x04,
        0x16, 0xf9, 0x7b, 0x48, 0x55, 0xbd, 0x60, 0x5e, 0xe4, 0xba, 0x17, 0x0a, 0xe4, 0x45, 0xf0,
        0xa8, 0x26, 0x1e, 0xaf, 0x0f, 0x9c, 0x00, 0xdb, 0xe0, 0x2f, 0xe0, 0xd9, 0x2e, 0xa9, 0x38,
        0x82, 0xa5, 0x79, 0x8b, 0xf3, 0xfd, 0x9d, 0x79, 0x35, 0x71, 0x64, 0x80, 0x9b, 0x46, 0x8f,
        0x14, 0x33, 0x0f, 0x49, 0x42, 0xd8, 0x02, 0xd8, 0x67, 0x9d, 0xdc, 0x9e, 0x03, 0x2f, 0x48,
        0x91, 0xc8, 0x6d, 0x0d, 0xf2, 0xc4, 0x7c, 0x90, 0x0b, 0x89, 0x90, 0xe4, 0x4b, 0x49, 0x62,
        0x83, 0xe0, 0xa6, 0x14, 0xe9, 0x07, 0xaf, 0x0d, 0xbd, 0xc0, 0xff, 0xc8, 0xf1, 0xb1, 0xfc,
        0x40, 0x76, 0x47, 0xa4, 0xef, 0xb1, 0x4d, 0xb5, 0xdd, 0x34, 0x54, 0xdb, 0x45, 0x63, 0xb5,
        0x9d, 0x7c, 0xa2, 0x76, 0x90, 0xae, 0xd4, 0x47, 0xe8, 0x66, 0x7d, 0x2f, 0xbf, 0x5b, 0x1f,
        0xa3, 0x07, 0xf5, 0x43, 0xf4, 0xa4, 0x75, 0x9c, 0xbf, 0x6a, 0x8d, 0x53, 0xbd, 0x75, 0x94,
        0xbe, 0xb5, 0x4e, 0xf3, 0x85, 0xe4, 0x29, 0xea, 0x4d, 0x9e, 0xa4, 0x81, 0xe4, 0x79, 0x9e,
        0x49, 0x9e, 0x23, 0x65, 0xeb, 0x9b, 0x51, 0x34, 0x51, 0x91, 0x6d, 0x6b, 0x42, 0x92, 0x68,
        0xa1, 0x02, 0x4e, 0x41, 0x52, 0x53, 0x36, 0x4f, 0x91, 0xed, 0xb4, 0x65, 0x53, 0x17, 0xe7,
        0x43, 0x9d, 0x23, 0xfc, 0x6b, 0x98, 0x90, 0x97, 0x00, 0xdb, 0xe0, 0x4f, 0xe0, 0xcf, 0xe0,
        0x06, 0xb8, 0x29, 0x9b, 0x27, 0xe4, 0xfd, 0x9d, 0x0f, 0x64, 0xab, 0x83, 0x37, 0x32, 0xcf,
        0x4c, 0x83, 0x20, 0x69, 0x49, 0x20, 0x66, 0x46, 0x34, 0xaf, 0x2d, 0x9b, 0x17, 0x81, 0xd4,
        0x79, 0x70, 0x03, 0xcc, 0x90, 0xa7, 0xbc, 0xe9, 0x4e, 0x53, 0x55, 0xf0, 0x2f, 0xe4, 0x8a,
        0x1b, 0x0e, 0x24, 0x91, 0x6c, 0x5b, 0x8c, 0x69, 0x8e, 0x90, 0x47, 0x52, 0x92, 0xd8, 0x26,
        0x72, 0x92, 0x52, 0x5f, 0xba, 0x71, 0x4b, 0xed, 0x9a, 0xd7, 0x19, 0xdb, 0x97, 0x3a, 0xc3,
        0x8f, 0xa5, 0xce, 0xd2, 0x85, 0xd4, 0x25, 0xba, 0x9e, 0x3a, 0xc1, 0x6f, 0x67, 0x27, 0xe8,
        0x5e, 0x76, 0x92, 0x1e, 0x65, 0xaf, 0xf2, 0xe7, 0xd9, 0x6b, 0xf4, 0x36, 0x7f, 0x99, 0x3e,
        0xe6, 0xa7, 0xf8, 0x5c, 0xbe, 0x44, 0x3d, 0xf9, 0x3d, 0x94, 0x28, 0x8d, 0xf2, 0x75, 0xa5,
        0x03, 0xb4, 0xbd, 0x34, 0x44, 0x23, 0xa5, 0x61, 0xfe, 0x07, 0x56, 0xe6, 0x2e, 0x76,
    ];
    assert_eq!((LIBZ_BTYPE2_IDAT[2] >> 1) & 0b11, 2);

    let png = build_custom_png(16, 16, 8, 6, 0, None, &[LIBZ_BTYPE2_IDAT]);
    let (w, h, decoded) = decode_png_rgb24(&png).expect("decode real libz BTYPE=2 RGBA PNG");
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
