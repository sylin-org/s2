//! RGB transforms and the native-first encoding ladder.

use super::{
    EncodedDisplayImage, RawDisplayImage, encode_png_deflate_gray, encode_png_deflate_rgb,
    encode_png_gray, encode_png_rgb,
};
use crate::adapter::MediaAdapter;
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayCompression};

/// Downscales an RGB24 buffer to `target_w` while preserving aspect ratio via area averaging.
///
/// If `target_w >= src_w`, returns an exact copy of `(src_w, src_h, src)`.
pub fn resize_rgb_aspect(src: &[u8], src_w: u32, src_h: u32, target_w: u32) -> (u32, u32, Vec<u8>) {
    if src_w == 0 || src_h == 0 || target_w == 0 {
        return (0, 0, Vec::new());
    }
    if target_w >= src_w {
        return (src_w, src_h, src.to_vec());
    }

    let dst_w = target_w;
    let dst_h = ((u64::from(target_w) * u64::from(src_h) + u64::from(src_w) / 2) / u64::from(src_w))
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

/// Encodes `img` through S²'s compression ladder:
/// - `DisplayCompression::None` -> `rust/raw-png` (stored-block PNG)
/// - `DisplayCompression::Lossy` or `prefer_jpeg` -> OS adapter JPEG hook -> fallback `rust/deflate-png`
/// - `DisplayCompression::Auto` | `DisplayCompression::Lossless` -> OS adapter lossless PNG hook -> fallback `rust/deflate-png`
///
/// Honors `opts.width` downscaling if `img.width > target_w`.
pub fn encode_display_with_ladder(
    adapter: &dyn MediaAdapter,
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
