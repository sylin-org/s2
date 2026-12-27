use super::*;
use futures_util::{TryStreamExt, stream};
use linqr::{prelude::*, value::Timestamp};
use linqr_stream::{PreRollPhase, TimedInput};
use std::{sync::Arc, time::Duration};

fn block(i: u64, value: f32) -> AudioPacket {
    AudioPacket::new(i * 10000, 48000, 2, vec![value; 960].into())
}
fn video(t: u64, motion: f32) -> VideoPacket {
    VideoPacket {
        pts_us: t,
        width: 2,
        height: 2,
        luma: 0.4,
        motion,
        keyframe_hint: false,
        rgb: Arc::from([255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0]),
    }
}

#[test]
fn mix_two_sines_with_independent_gains_and_align_mono() {
    let sine = |f: f32| {
        AudioPacket::new(
            0,
            48000,
            1,
            (0..480)
                .map(|i| (std::f32::consts::TAU * i as f32 * f / 48000.0).sin())
                .collect(),
        )
    };
    let a = sine(400.0);
    let b = sine(700.0);
    let mut mix = MixPass {
        sample_rate_hz: 48000,
        channels: 2,
        gains: vec![0.25, 0.5],
    };
    let out = mix.process(vec![a.clone(), b.clone()]).unwrap();
    for (i, pair) in out.pcm.as_chunks::<2>().0.iter().enumerate() {
        assert_eq!(pair[0], pair[1]);
        assert!((pair[0] - (a.pcm[i] * 0.25 + b.pcm[i] * 0.5)).abs() < 1e-6);
    }
    mix.gains = vec![2.0, 2.0];
    let out = mix
        .process(vec![
            a,
            AudioPacket::new(0, 24000, 1, vec![1.0; 240].into()),
        ])
        .unwrap();
    assert_eq!(out.pcm.len(), 960);
    assert!(out.pcm.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
}

#[test]
fn sustained_duck_limits_gain_delta_across_stereo_blocks_and_recovers() {
    let ms = Duration::from_millis;
    let mut meter = MeterPass::new(-30.0, ms(20)).unwrap();
    let mut duck = DuckPass::new(-20.0, ms(5), ms(10)).unwrap();
    let mut prev = 1.0;
    for i in 0..24 {
        let on = meter
            .process(block(i, if i < 10 { 0.4 } else { 0.0 }))
            .unwrap();
        assert_eq!(on, (2..10).contains(&i));
        duck.update(i * 10000, on).unwrap();
        let out = duck.apply(block(i, 1.0)).unwrap();
        for pair in out.pcm.as_chunks::<2>().0 {
            assert_eq!(pair[0], pair[1]);
            assert!((pair[0] - prev).abs() <= 0.9 / 240.0);
            prev = pair[0];
        }
        if i == 9 {
            assert!((prev - 0.1).abs() < 1e-5)
        }
    }
    assert!((prev - 1.0).abs() < 1e-5);
}

#[tokio::test]
async fn boolean_signal_and_linear_gain_compose() {
    let d = Duration::from_millis(1);
    let result = DuckPass::new(-6.0, d, d)
        .unwrap()
        .controlled(stream::iter([block(0, 1.0)]), stream::iter([true]))
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    let out = GainPass(0.5).process(result[0].clone()).unwrap();
    assert!((out.peak_db + 6.0).abs() < 0.3);
    assert!((out.pcm[959] - 0.25).abs() < 0.002);
}

#[tokio::test]
async fn feed_filters_both_packet_types_without_rebuilding_buffers() {
    let frame = video(2, 0.6);
    let rgb = frame.rgb.clone();
    let hits = FilterPass(VideoPacket::rule(|p| p.motion > 0.5))
        .stream(stream::iter([video(1, 0.2), frame]))
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(Arc::ptr_eq(&rgb, &hits[0].rgb));
    let audio = block(2, 1.0);
    let pcm = audio.pcm.clone();
    let hits = FilterPass(AudioPacket::rule(|p| p.speaking))
        .stream(stream::iter([block(1, 0.0), audio]))
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(Arc::ptr_eq(&pcm, &hits[0].pcm));
}

#[tokio::test]
async fn bounded_history_preserves_identity_and_arrival_order() {
    let d = Duration::from_micros(5);
    let frames = [
        video(0, 0.1),
        video(1, 0.2),
        video(2, 0.3),
        video(3, 1.0),
        video(8, 0.2),
        video(9, 0.2),
    ];
    let rgb = frames.each_ref().map(|v| v.rgb.clone());
    let packets = stream::iter(
        frames
            .into_iter()
            .map(|v| TimedInput::arrival(Timestamp::from_micros(v.pts_us as i64), v)),
    );
    let out = PreRollPass::new(d, d, 2, Some(VideoPacket::rule(|v| v.motion > 0.9)))
        .unwrap()
        .stream(packets)
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    assert_eq!(out.len(), 4);
    for (i, e) in out.iter().enumerate() {
        assert!(Arc::ptr_eq(&rgb[i + 1], &e.row.rgb))
    }
    assert_eq!(
        out.iter().map(|e| e.phase).collect::<Vec<_>>(),
        [
            PreRollPhase::PreRoll,
            PreRollPhase::PreRoll,
            PreRollPhase::Trigger,
            PreRollPhase::PostRoll
        ]
    );
    let mut audio = PreRollPass::<AudioPacket>::new(d, d, 1, None).unwrap();
    let first = block(0, 1.0);
    let pcm = first.pcm.clone();
    assert_eq!(audio.push(0, first, false).unwrap().count(), 0);
    assert!(Arc::ptr_eq(
        &pcm,
        &audio
            .push(1, block(1, 0.0), true)
            .unwrap()
            .next()
            .unwrap()
            .row
            .pcm
    ));
}

#[test]
fn scale_preserves_aspect_and_gray_channels() {
    let out = ScalePass {
        width: Some(1),
        mode: s2_spec::DisplayColorMode::Gray,
    }
    .process(video(0, 0.0))
    .unwrap();
    assert_eq!((out.width, out.height), (1, 1));
    assert_eq!(&*out.rgb, &[out.rgb[0]; 3]);
}
