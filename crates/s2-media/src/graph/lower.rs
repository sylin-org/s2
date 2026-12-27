use super::*;
use crate::pipeline::{PipelineSource, PipelineSpec, normalize_file_path, validate_pipeline_slots};
use s2_spec::{DisplayColorMode, S2Error, S2OutputFormat, WireFormat};

impl PipelineSource {
    pub(crate) fn source_node(&self) -> SourceNode {
        match self {
            Self::ScreenCapture {
                monitor_key,
                interval,
                motion_filter,
                ..
            } => SourceNode::ScreenCapture {
                monitor_key: monitor_key.clone(),
                interval: *interval,
                motion_filter: motion_filter.clone().map(Box::new),
            },
            Self::FileImage { path, .. } => SourceNode::FileImage {
                path: normalize_file_path(path),
            },
            Self::FileMedia {
                path,
                channels,
                loop_media,
                ..
            } => SourceNode::FileMedia {
                path: normalize_file_path(path),
                channels: *channels,
                signals: self.signal_set(),
                loop_media: *loop_media,
            },
            Self::Audio {
                device_key,
                direction,
                channels,
                ..
            } => SourceNode::LiveAudio {
                device_key: device_key.clone(),
                direction: *direction,
                channels: *channels,
            },
        }
    }
}

impl PipelineSpec {
    /// Lower legacy track selection and per-track options into explicit edges.
    /// Multiple selected audio tracks always meet at a Mix node.
    pub fn to_graph(&self) -> Result<MediaGraph, S2Error> {
        validate_pipeline_slots(self)?;
        let sink = match self.output {
            S2OutputFormat::AudioWav => SinkNode::Wav,
            S2OutputFormat::AudioMp3 => SinkNode::Mp3,
            S2OutputFormat::AudioAac => SinkNode::Aac,
            S2OutputFormat::VideoMp4 => SinkNode::Mp4,
            S2OutputFormat::ImagePng => SinkNode::Png,
            S2OutputFormat::ImageJpeg => SinkNode::Jpeg,
            S2OutputFormat::Wire(WireFormat::MultipartMixedReplace) => SinkNode::Mjpeg,
            _ => return Err(invalid("unsupported media output")),
        };
        let mut graph = MediaGraph {
            take: self.take,
            within: self.within,
            hw: self.hw,
            bitrate_kbps: self.bitrate_kbps,
            ..Default::default()
        };
        let mut audio = Vec::new();
        let mut video = None;
        for src in &self.sources {
            let id = graph.add(Node::Source(src.source_node()));
            let signals = src.signal_set();
            if signals.visual
                && matches!(
                    sink,
                    SinkNode::Mp4 | SinkNode::Png | SinkNode::Jpeg | SinkNode::Mjpeg
                )
            {
                let (width, mode) = match src {
                    PipelineSource::ScreenCapture { width, mode, .. }
                    | PipelineSource::FileImage { width, mode, .. }
                    | PipelineSource::FileMedia { width, mode, .. } => (*width, *mode),
                    _ => unreachable!(),
                };
                video = Some(if width.is_some() || mode != DisplayColorMode::Rgb {
                    let scaled = graph.add(Node::Pass(PassNode::Scale { width, mode }));
                    graph.connect(id, scaled, PortKind::Video);
                    scaled
                } else {
                    id
                });
            }
            if signals.audio
                && matches!(
                    sink,
                    SinkNode::Mp4 | SinkNode::Wav | SinkNode::Mp3 | SinkNode::Aac
                )
            {
                let gain = match src {
                    PipelineSource::FileMedia { gain, .. } | PipelineSource::Audio { gain, .. } => {
                        *gain
                    }
                    _ => unreachable!(),
                };
                audio.push((id, gain));
            }
        }
        // File readers supply the clock when combined with live capture.
        audio.sort_by_key(|(id, _)| match &graph.nodes[*id] {
            Node::Source(SourceNode::FileMedia { signals, .. }) => usize::from(!signals.visual),
            _ => 2,
        });
        let sound = match audio.as_slice() {
            [] => None,
            [(id, gain)] if *gain == 1.0 => Some(*id),
            [(id, gain)] => {
                let node = graph.add(Node::Pass(PassNode::Gain { linear: *gain }));
                graph.connect(*id, node, PortKind::Audio);
                Some(node)
            }
            _ => {
                let node = graph.add(Node::Pass(PassNode::Mix {
                    gains: audio.iter().map(|(_, g)| *g).collect(),
                }));
                for (source, _) in audio {
                    graph.connect(source, node, PortKind::Audio);
                }
                Some(node)
            }
        };
        let mut sound = sound;
        let mut history = false;
        for pass in &self.passes {
            match pass {
                PipelinePass::SessionGate { .. } if history => {
                    return Err(invalid(
                        "place the session gate before pre-roll so closed frames cannot be buffered",
                    ));
                }
                PipelinePass::Motion { .. } if history => {
                    return Err(invalid("use only one pre-roll window"));
                }
                PipelinePass::Motion { .. } => history = true,
                _ => {}
            }
            pass.wire(&mut graph, &mut sound, &mut video)?;
        }
        let out = graph.add(Node::Sink(sink));
        if let Some(id) = video {
            graph.connect(id, out, PortKind::Video)
        }
        if let Some(id) = sound {
            graph.connect(id, out, PortKind::Audio)
        }
        graph.validate()?;
        Ok(graph)
    }
}

use s2_spec::AudioDirection;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Sidechain {
    Samples {
        device_key: Option<String>,
        direction: AudioDirection,
        threshold_db: f32,
        sustained: Duration,
    },
    RecordingActive,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PipelinePass {
    Duck {
        by: Sidechain,
        floor_db: f32,
        attack: Duration,
        release: Duration,
    },
    SessionGate {
        locked: bool,
    },
    Motion {
        threshold: f32,
        pre: Duration,
        post: Duration,
    },
}

impl PipelinePass {
    fn wire(
        &self,
        graph: &mut MediaGraph,
        sound: &mut Option<NodeId>,
        video: &mut Option<NodeId>,
    ) -> Result<(), S2Error> {
        let (track, pass, control) = match self {
            Self::Duck {
                by,
                floor_db,
                attack,
                release,
            } => {
                let control = match by {
                    Sidechain::Samples {
                        device_key,
                        direction,
                        threshold_db,
                        sustained,
                    } => {
                        let source = graph.add(Node::Source(SourceNode::LiveAudio {
                            device_key: device_key.clone(),
                            direction: *direction,
                            channels: None,
                        }));
                        let meter = graph.add(Node::Pass(PassNode::Meter {
                            threshold_db: *threshold_db,
                            sustained: *sustained,
                        }));
                        graph.connect(source, meter, PortKind::Audio);
                        meter
                    }
                    Sidechain::RecordingActive => {
                        graph.add(Node::Source(SourceNode::ExternalControl {
                            target: "system.audio.recording.active".into(),
                        }))
                    }
                };
                (
                    sound,
                    PassNode::Duck {
                        floor_db: *floor_db,
                        attack: *attack,
                        release: *release,
                    },
                    Some(control),
                )
            }
            Self::SessionGate { locked } => {
                let control = graph.add(Node::Source(SourceNode::ExternalControl {
                    target: "system.session.locked".into(),
                }));
                (video, PassNode::Gate { open_when: *locked }, Some(control))
            }
            Self::Motion {
                threshold,
                pre,
                post,
            } => {
                if !(0.0..=1.0).contains(threshold) || pre.is_zero() {
                    return Err(invalid(
                        "motion needs a positive pre-roll and threshold in 0..=1",
                    ));
                }
                (
                    video,
                    PassNode::PreRoll {
                        kind: PortKind::Video,
                        pre_roll: *pre,
                        post_roll: *post,
                        max_buffered: 180,
                        rule: Some(PacketRule::MotionAbove(*threshold)),
                    },
                    None,
                )
            }
        };
        let kind = pass.output();
        let id = graph.add(Node::Pass(pass));
        let source = track
            .replace(id)
            .ok_or_else(|| invalid("pass requires a matching input and output track"))?;
        graph.connect(source, id, kind);
        if let Some(control) = control {
            graph.connect(control, id, PortKind::Control);
        }
        Ok(())
    }
}
