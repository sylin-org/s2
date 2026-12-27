use super::*;
use crate::pipeline::SignalSet;
use s2_spec::{AudioDirection, TrustRing};
use std::{sync::Arc, time::Duration};

fn bundle() -> Node {
    Node::Source(SourceNode::FileMedia {
        path: "clip.mkv".into(),
        signals: SignalSet::AV,
        channels: None,
        loop_media: false,
    })
}
fn live(direction: AudioDirection) -> Node {
    Node::Source(SourceNode::LiveAudio {
        device_key: None,
        direction,
        channels: None,
    })
}
#[test]
fn packet_levels_use_dbfs_and_preserve_buffer() {
    let buf: Arc<[f32]> = Arc::from([1.0, 0.0, -1.0, 0.0]);
    let packet = AudioPacket::new(0, 48000, 2, buf.clone());
    assert!(Arc::ptr_eq(&buf, &packet.pcm));
    assert!((packet.rms_db + 3.0103).abs() < 0.0001);
    assert_eq!(packet.peak_db, 0.0);
    assert!(packet.speaking);
    let quiet = AudioPacket::new(0, 48000, 1, Arc::from([0.0; 8]));
    assert!(!quiet.speaking && quiet.rms_db.is_finite());
}
#[test]
fn bundle_selects_only_requested_ports_and_allows_override() {
    for sink in [
        SinkNode::Mp4,
        SinkNode::Wav,
        SinkNode::Aac,
        SinkNode::Mp3,
        SinkNode::Mjpeg,
        SinkNode::Png,
        SinkNode::Spectrum,
    ] {
        let mut graph = MediaGraph::default();
        let file = graph.add(bundle());
        let out = graph.add(Node::Sink(sink));
        graph.connect_bundle(file, out, None).unwrap();
        graph.validate().unwrap();
        assert_eq!(graph.edges.len(), if sink == SinkNode::Mp4 { 2 } else { 1 });
        assert_eq!(graph.policy_targets(), ["system.file.read"]);
        assert_eq!(
            serde_json::from_str::<MediaGraph>(&serde_json::to_string(&graph).unwrap()).unwrap(),
            graph
        );
    }
    let mut graph = MediaGraph::default();
    let file = graph.add(bundle());
    let mic = graph.add(live(AudioDirection::Recording));
    let out = graph.add(Node::Sink(SinkNode::Mp4));
    graph.connect_bundle(file, out, Some(mic)).unwrap();
    graph.validate().unwrap();
    assert_eq!(graph.edges[1].from, PortRef::new(mic, PortKind::Audio));
    graph.connect(file, out, PortKind::Audio);
    assert!(graph.validate().is_err());
}
#[test]
fn unknown_nodes_ports_mismatches_and_cycles_fail_closed() {
    let mut graph = MediaGraph::default();
    let a = graph.add(Node::Pass(PassNode::Gain { linear: 1.0 }));
    let b = graph.add(Node::Pass(PassNode::Gain { linear: 1.0 }));
    let out = graph.add(Node::Sink(SinkNode::Wav));
    graph.connect(a, b, PortKind::Audio);
    graph.connect(b, a, PortKind::Audio);
    graph.connect(b, out, PortKind::Audio);
    assert!(graph.validate().unwrap_err().to_string().contains("cycle"));
    graph.nodes[a] = bundle();
    graph.edges.remove(1);
    graph.validate().unwrap();
    for bad in [
        PortRef::new(999, PortKind::Audio),
        PortRef::new(a, PortKind::Video),
        PortRef {
            node: a,
            port: "bad",
        },
    ] {
        graph.edges[0].from = bad;
        assert!(graph.validate().is_err());
    }
    graph.edges.clear();
    assert!(graph.validate().is_err());
}

pub(super) fn sidechain() -> MediaGraph {
    let mut graph = MediaGraph::default();
    let main = graph.add(live(AudioDirection::Playback));
    let mic = graph.add(live(AudioDirection::Recording));
    let meter = graph.add(Node::Pass(PassNode::Meter {
        threshold_db: -35.0,
        sustained: Duration::from_millis(10),
    }));
    let duck = graph.add(Node::Pass(PassNode::Duck {
        floor_db: -20.0,
        attack: Duration::from_millis(5),
        release: Duration::from_millis(30),
    }));
    let out = graph.add(Node::Sink(SinkNode::Wav));
    graph.connect(main, duck, PortKind::Audio);
    graph.connect(mic, meter, PortKind::Audio);
    graph.connect(meter, duck, PortKind::Control);
    graph.connect(duck, out, PortKind::Audio);
    graph
}

#[test]
fn control_edges_constrain_the_entire_graph() {
    let graph = sidechain();
    graph.validate().unwrap();
    let targets = graph.policy_targets();
    assert_eq!(
        targets,
        [
            "system.audio.playback.samples",
            "system.audio.recording.samples"
        ]
    );
    use s2_spec::{CapabilityPolicy, PolicyVerb};
    let mut policy = CapabilityPolicy::default();
    for (key, limit) in targets.iter().zip([TrustRing::Mesh, TrustRing::Local]) {
        policy.overrides.entry(key.clone()).or_default().stream = Some(limit);
    }
    let ceiling = |target: &String| policy.effective_ceiling(target, PolicyVerb::Stream, false);
    assert_eq!(ceiling(&targets[0]), TrustRing::Mesh);
    assert_eq!(targets.iter().map(ceiling).min(), Some(TrustRing::Local));
}

#[test]
fn replay_ducks_only_after_sustained_mic_then_releases() {
    let mut runtime = MediaGraphRuntime::new(sidechain()).unwrap();
    let mut samples = Vec::new();
    for (i, level) in [0.5, 0.5, 0.0].into_iter().enumerate() {
        let audio = |value| {
            Packet::Audio(AudioPacket::new(
                i as u64 * 10_000,
                48000,
                1,
                Arc::from([value; 480]),
            ))
        };
        let out = runtime
            .process([(0, audio(1.0)), (1, audio(level))])
            .unwrap();
        let [Packet::Audio(p)] = out.as_slice() else {
            panic!("expected one output block")
        };
        samples.extend_from_slice(&p.pcm);
    }
    assert_eq!(samples[479], 1.0);
    assert!(samples[959] < 0.23 && samples[1439] > 0.4);
    assert!(samples.windows(2).all(|p| (p[1] - p[0]).abs() < 0.004));
}

#[test]
fn finite_mix_preserves_secondary_tail_at_end_of_stream() {
    let mut g = MediaGraph::default();
    let a = g.add(bundle());
    let b = g.add(bundle());
    let mix = g.add(Node::Pass(PassNode::Mix {
        gains: vec![1.0, 0.5],
    }));
    let out = g.add(Node::Sink(SinkNode::Wav));
    for src in [a, b] {
        g.connect(src, mix, PortKind::Audio);
    }
    g.connect(mix, out, PortKind::Audio);
    let mut rt = MediaGraphRuntime::new(g).unwrap();
    let audio = |n| Packet::Audio(AudioPacket::new(0, 8000, 1, vec![0.25; n].into()));
    let first = rt.process([(a, audio(8)), (b, audio(12))]).unwrap();
    let [Packet::Audio(p)] = first.as_slice() else {
        panic!()
    };
    assert_eq!(&*p.pcm, &[0.375; 8]);
    rt.end_source(a);
    rt.end_source(b);
    let last = rt.process([]).unwrap();
    let [Packet::Audio(p)] = last.as_slice() else {
        panic!()
    };
    assert_eq!(p.pts_us, 1000);
    assert_eq!(&*p.pcm, &[0.125; 4]);
    assert!(rt.process([]).unwrap().is_empty());
}

#[test]
fn replay_flushes_retained_video_through_filter_without_copy() {
    let mut g = MediaGraph::default();
    let src = g.add(bundle());
    let history = g.add(Node::Pass(PassNode::PreRoll {
        kind: PortKind::Video,
        pre_roll: Duration::from_secs(1),
        post_roll: Duration::from_millis(10),
        max_buffered: 2,
        rule: Some(PacketRule::MotionAbove(0.8)),
    }));
    let filter = g.add(Node::Pass(PassNode::Filter(PacketRule::MotionAbove(0.1))));
    let sink = g.add(Node::Sink(SinkNode::Png));
    for (from, to) in [(src, history), (history, filter), (filter, sink)] {
        g.connect(from, to, PortKind::Video);
    }
    let mut rt = MediaGraphRuntime::new(g).unwrap();
    let rgb: Arc<[u8]> = Arc::from([0, 1, 2]);
    let inputs = [0.3, 0.0, 0.2, 0.9]
        .into_iter()
        .enumerate()
        .map(|(i, motion)| {
            (
                src,
                Packet::Video(VideoPacket {
                    pts_us: i as u64 * 1000,
                    width: 1,
                    height: 1,
                    motion,
                    luma: 0.0,
                    keyframe_hint: false,
                    rgb: rgb.clone(),
                }),
            )
        });
    let out = rt.process(inputs).unwrap();
    assert_eq!(
        out.iter().map(Packet::pts_us).collect::<Vec<_>>(),
        [2000, 3000]
    );
    assert!(
        out.iter()
            .all(|p| matches!(p, Packet::Video(p) if Arc::ptr_eq(&p.rgb,&rgb)))
    );
}

#[test]
fn gate_waits_for_observation_closes_and_reopens_without_copy() {
    let mut graph = MediaGraph::default();
    let video = graph.add(bundle());
    let state = graph.add(Node::Source(SourceNode::ExternalControl {
        target: "system.session.locked".into(),
    }));
    let gate = graph.add(Node::Pass(PassNode::Gate { open_when: false }));
    let sink = graph.add(Node::Sink(SinkNode::Mjpeg));
    graph.connect(video, gate, PortKind::Video);
    graph.connect(state, gate, PortKind::Control);
    graph.connect(gate, sink, PortKind::Video);
    let mut runtime = MediaGraphRuntime::new(graph).unwrap();
    let rgb: Arc<[u8]> = Arc::from([1, 2, 3]);
    for (i, (locked, visible)) in [
        (None, false),
        (Some(false), true),
        (None, true),
        (Some(true), false),
        (None, false),
        (Some(false), true),
    ]
    .into_iter()
    .enumerate()
    {
        let pts_us = i as u64;
        let mut arrivals = vec![(
            video,
            Packet::Video(VideoPacket {
                pts_us,
                width: 1,
                height: 1,
                luma: 0.0,
                motion: 0.0,
                keyframe_hint: true,
                rgb: rgb.clone(),
            }),
        )];
        if let Some(locked) = locked {
            arrivals.push((
                state,
                Packet::Control {
                    pts_us,
                    level: f32::from(locked),
                },
            ));
        }
        let result = runtime.process(arrivals).unwrap();
        assert_eq!(result.len(), usize::from(visible));
        if visible {
            assert!(matches!(&result[0],Packet::Video(p) if Arc::ptr_eq(&rgb,&p.rgb)));
        }
    }
}
