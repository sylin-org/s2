use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayPreviewFrame};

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
// Pure-Rust RFC-2083 PNG Encoder (Zero Dependencies)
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

fn encode_png_inner(width: u32, height: u32, color_type: u8, bpp: usize, pixels: &[u8]) -> Vec<u8> {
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
    push_png_chunk(&mut png, *b"IDAT", &idat);
    push_png_chunk(&mut png, *b"IEND", &[]);
    png
}

/// Encodes an 8-bit RGB24 buffer as a standards-compliant RFC-2083 PNG (color type 2).
pub fn encode_png_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    encode_png_inner(width, height, 2, 3, rgb)
}

/// Encodes an 8-bit grayscale buffer as a standards-compliant RFC-2083 PNG (color type 0).
pub fn encode_png_gray(width: u32, height: u32, gray: &[u8]) -> Vec<u8> {
    encode_png_inner(width, height, 0, 1, gray)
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
// Stateful Screen Motion & Ambilight Physics Tracker
// ============================================================================

/// Tracks consecutive display frames to compute motion, changed pixel percentage,
/// scene luma, dominant ambilight color, and encoded PNG previews.
#[derive(Clone, Debug, Default)]
pub struct ScreenPhysicsTracker {
    prev_gray: Option<(u32, u32, Vec<u8>)>,
}

impl ScreenPhysicsTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Processes a raw display image into a [`DisplayPreviewFrame`] and raw PNG bytes.
    pub fn process(
        &mut self,
        img: &RawDisplayImage,
        opts: DisplayCaptureOptions,
        ts_ms: u64,
    ) -> (DisplayPreviewFrame, Vec<u8>) {
        let (w, h, resized_buf);
        let rgb_slice: &[u8] = if let Some(target_w) = opts.width
            && img.width > target_w
        {
            let (rw, rh, buf) = resize_rgb_aspect(&img.rgb, img.width, img.height, target_w);
            w = rw;
            h = rh;
            resized_buf = buf;
            &resized_buf
        } else {
            w = img.width;
            h = img.height;
            &img.rgb
        };

        let gray = rgb_to_gray(rgb_slice);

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
            for px in rgb_slice.as_chunks::<3>().0 {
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
            Some((pw, ph, prev)) if *pw == w && *ph == h && prev.len() == gray.len() && !gray.is_empty() => {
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

        let png = match opts.mode {
            DisplayColorMode::Gray => encode_png_gray(w, h, &gray),
            DisplayColorMode::Rgb => encode_png_rgb(w, h, rgb_slice),
        };

        self.prev_gray = Some((w, h, gray));

        let frame = DisplayPreviewFrame {
            monitor_id: img.monitor_id.clone(),
            ts_ms,
            width: w,
            height: h,
            native_width: img.native_width,
            native_height: img.native_height,
            mode: opts.mode.as_str().to_owned(),
            mime: "image/png".to_owned(),
            bytes: png.len() as u64,
            motion,
            changed_pct,
            luma,
            dominant_color,
            data_b64: encode_base64(&png),
        };

        (frame, png)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses PNG chunks and verifies signature, chunk order (`IHDR`, `IDAT`, `IEND`),
    /// CRC-32 for every chunk, and zlib/Adler-32 integrity of `IDAT`.
    fn assert_valid_png(png: &[u8], expected_w: u32, expected_h: u32, expected_color_type: u8) {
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

        // Validate zlib header + stored DEFLATE blocks + Adler-32
        assert!(idat_bytes.len() >= 2 + 5 + 4);
        assert_eq!(idat_bytes[0], 0x78);
        assert_eq!(idat_bytes[1], 0x01);
        assert_eq!((u16::from(idat_bytes[0]) * 256 + u16::from(idat_bytes[1])) % 31, 0);

        let mut zpos = 2usize;
        let mut inflated = Vec::new();
        let mut saw_final = false;
        while zpos < idat_bytes.len() - 4 {
            let hdr = idat_bytes[zpos];
            let bfinal = hdr & 1;
            let btype = (hdr >> 1) & 0b11;
            assert_eq!(btype, 0, "expected stored DEFLATE block");
            let blen = u16::from_le_bytes(idat_bytes[zpos + 1..zpos + 3].try_into().unwrap());
            let bnlen = u16::from_le_bytes(idat_bytes[zpos + 3..zpos + 5].try_into().unwrap());
            assert_eq!(blen, !bnlen, "DEFLATE stored NLEN mismatch");
            let bstart = zpos + 5;
            let bend = bstart + usize::from(blen);
            inflated.extend_from_slice(&idat_bytes[bstart..bend]);
            zpos = bend;
            if bfinal == 1 {
                saw_final = true;
                break;
            }
        }
        assert!(saw_final);
        assert_eq!(zpos + 4, idat_bytes.len());
        let stored_adler = u32::from_be_bytes(idat_bytes[zpos..zpos + 4].try_into().unwrap());
        assert_eq!(stored_adler, adler32(&inflated));
        let bpp = if expected_color_type == 2 { 3 } else { 1 };
        assert_eq!(
            inflated.len(),
            (expected_h as usize) * (1 + (expected_w as usize) * bpp)
        );
    }

    #[test]
    fn png_encoder_rgb_and_gray_produce_valid_chunks_and_multiblock_deflate() {
        // Small RGB image
        let rgb = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let png_rgb = encode_png_rgb(2, 2, &rgb);
        assert_valid_png(&png_rgb, 2, 2, 2);

        // Small Grayscale image
        let gray = rgb_to_gray(&rgb);
        assert_eq!(gray.len(), 4);
        assert_eq!(gray[3], 255);
        let png_gray = encode_png_gray(2, 2, &gray);
        assert_valid_png(&png_gray, 2, 2, 0);

        // Large RGB image (> 65,535 bytes raw scanlines to exercise multi-block stored DEFLATE)
        let w = 200u32;
        let h = 150u32;
        let big_rgb = vec![0x5Au8; (w * h * 3) as usize];
        let big_png = encode_png_rgb(w, h, &big_rgb);
        assert_valid_png(&big_png, w, h, 2);
    }

    #[test]
    fn resize_rgb_aspect_preserves_16_by_9_and_clamps_upscale() {
        let src_w = 1920u32;
        let src_h = 1080u32;
        let mut src = vec![0u8; (src_w * src_h * 3) as usize];
        // Fill uniform amber (#ff8020)
        for px in src.as_chunks_mut::<3>().0 {
            px[0] = 0xFF;
            px[1] = 0x80;
            px[2] = 0x20;
        }
        let (dw, dh, dst) = resize_rgb_aspect(&src, src_w, src_h, 320);
        assert_eq!((dw, dh), (320, 180));
        assert_eq!(dst.len(), 320 * 180 * 3);
        assert_eq!(&dst[0..3], &[0xFF, 0x80, 0x20]);

        // target_w >= src_w returns original dimensions unchanged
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
        };

        // Frame 1: motion == 0.0
        let (f1, png1) = tracker.process(&solid_a, opts, 1_000);
        assert_eq!(f1.width, 32);
        assert_eq!(f1.height, 18);
        assert_eq!(f1.motion, 0.0);
        assert_eq!(f1.changed_pct, 0.0);
        assert_eq!(f1.dominant_color, "#285078");
        assert!(f1.luma > 0.2 && f1.luma < 0.4);
        assert_eq!(f1.bytes, png1.len() as u64);
        assert_valid_png(&png1, 32, 18, 2);

        // Frame 2: identical frame -> motion == 0.0, changed_pct == 0.0
        let (f2, _png2) = tracker.process(&solid_a, opts, 1_500);
        assert_eq!(f2.motion, 0.0);
        assert_eq!(f2.changed_pct, 0.0);

        // Frame 3: bright changed frame -> motion > 0.0 and changed_pct == 100.0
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
            },
            2_000,
        );
        assert!(f3.motion > 0.4, "expected large motion, got {}", f3.motion);
        assert_eq!(f3.changed_pct, 100.0);
        assert_eq!(f3.mode, "gray");
        assert_eq!(f3.dominant_color, "#dcdcdc");
        assert_valid_png(&png3, 32, 18, 0);
    }
}
