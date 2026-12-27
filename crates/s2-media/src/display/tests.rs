use super::png::tests::decode_and_verify_png;
use super::*;
use crate::adapter::{MediaAdapter, S2Error};
use crate::fixture::FixtureAdapter;
use s2_spec::{DisplayCaptureOptions, DisplayColorMode, DisplayCompression};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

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

    let auto_enc =
        encode_display_with_ladder(&adapter, &img, DisplayCaptureOptions::default(), false);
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
    let adapter: Arc<dyn MediaAdapter> = Arc::new(FixtureAdapter);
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
    assert!(
        p1.frame.data_b64.is_empty(),
        "hub must skip Base64 on shared broadcast"
    );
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

    impl MediaAdapter for SessionMockAdapter {
        fn media_host(&self) -> String {
            "session".into()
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

    let adapter: Arc<dyn MediaAdapter> = Arc::new(SessionMockAdapter {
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
