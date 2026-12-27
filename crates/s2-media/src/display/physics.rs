//! Per-stream measurements and lazy encoding of broadcast frame payloads.

use super::{
    EncodedDisplayImage, RawDisplayImage, encode_base64, encode_display_with_ladder,
    encode_png_deflate_gray, encode_png_deflate_rgb, encode_png_gray, encode_png_rgb,
    resize_rgb_aspect, rgb_to_gray,
};
use crate::adapter::MediaAdapter;
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayCompression, DisplayPreviewFrame};
use std::sync::Arc;
use std::time::Instant;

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
        adapter: &dyn MediaAdapter,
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

    pub(crate) fn observe_rgb(&mut self, image: &RawDisplayImage) -> (f32, f32) {
        let gray = rgb_to_gray(&image.rgb);
        let (luma, motion, _) = self.measure(image.width, image.height, &gray);
        self.prev_gray = Some((image.width, image.height, gray));
        (luma as f32, motion as f32)
    }

    fn measure(&self, width: u32, height: u32, gray: &[u8]) -> (f64, f64, f64) {
        // Average scene luma (0.0..=1.0, rounded to 3 decimals)
        let luma = if gray.is_empty() {
            0.0
        } else {
            let sum: u64 = gray.iter().map(|&v| u64::from(v)).sum();
            let mean = (sum as f64) / ((gray.len() as f64) * 255.0);
            (mean * 1000.0).round() / 1000.0
        };

        // Frame-to-frame motion & changed pixel percentage (|delta| >= 12)
        let (motion, changed_pct) = match &self.prev_gray {
            Some((pw, ph, prev))
                if *pw == width
                    && *ph == height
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

        (luma, motion, changed_pct)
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

        let (luma, motion, changed_pct) = self.measure(sized.width, sized.height, &gray);
        (sized, gray, luma, dominant_color, motion, changed_pct)
    }
}
