use crate::{HardwareAccel, pipeline::SignalSet};
use linqr_wire::WireQuery;
use s2_spec::{AudioChannelLayout, AudioDirection, DisplayColorMode, S2Error};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    time::Duration,
};

pub type NodeId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PortKind {
    Video,
    Audio,
    Control,
}
impl PortKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Control => "control",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct PortRef {
    pub node: NodeId,
    pub port: &'static str,
}
impl<'de> Deserialize<'de> for PortRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Port {
            node: NodeId,
            port: PortKind,
        }
        let p = Port::deserialize(d)?;
        Ok(Self::new(p.node, p.port))
    }
}
impl PortRef {
    pub const fn new(node: NodeId, kind: PortKind) -> Self {
        Self {
            node,
            port: kind.name(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Edge {
    pub from: PortRef,
    pub to: PortRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SourceNode {
    ScreenCapture {
        monitor_key: Option<String>,
        interval: Duration,
        motion_filter: Option<Box<WireQuery>>,
    },
    FileImage {
        path: String,
    },
    FileMedia {
        path: String,
        signals: SignalSet,
        channels: Option<AudioChannelLayout>,
        loop_media: bool,
    },
    LiveAudio {
        device_key: Option<String>,
        direction: AudioDirection,
        channels: Option<AudioChannelLayout>,
    },
    ExternalControl {
        target: String,
    },
}
impl SourceNode {
    pub fn policy_target(&self) -> String {
        match self {
            Self::ScreenCapture { monitor_key, .. } => monitor_key.as_ref().map_or_else(
                || "system.display.capture".into(),
                |id| format!("system.display/{id}.capture"),
            ),
            Self::FileImage { .. } | Self::FileMedia { .. } => "system.file.read".into(),
            Self::LiveAudio {
                device_key,
                direction,
                ..
            } => {
                let role = direction.as_str();
                match device_key {
                    Some(id) => format!("system.audio.{role}[{id}].samples"),
                    None => format!("system.audio.{role}.samples"),
                }
            }
            Self::ExternalControl { target } => target.clone(),
        }
    }
    pub fn provides(&self, kind: PortKind) -> bool {
        match self {
            Self::ScreenCapture { .. } | Self::FileImage { .. } => kind == PortKind::Video,
            Self::FileMedia { signals, .. } => match kind {
                PortKind::Audio => signals.audio,
                PortKind::Video => signals.visual,
                _ => false,
            },
            Self::LiveAudio { .. } => kind == PortKind::Audio,
            Self::ExternalControl { .. } => kind == PortKind::Control,
        }
    }
}

/// Serializable packet predicates. Display capture also supports a source-level scalar query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PacketRule {
    Speaking,
    RmsAbove(f32),
    MotionAbove(f32),
}
impl PacketRule {
    pub fn kind(&self) -> PortKind {
        match self {
            Self::Speaking | Self::RmsAbove(_) => PortKind::Audio,
            Self::MotionAbove(_) => PortKind::Video,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PassNode {
    /// Inputs follow edge declaration order. The first supplies the output clock.
    Mix {
        gains: Vec<f32>,
    },
    Duck {
        floor_db: f32,
        attack: Duration,
        release: Duration,
    },
    Gain {
        linear: f32,
    },
    Filter(PacketRule),
    /// Admit a frame only after the matching control has actually been observed.
    Gate {
        open_when: bool,
    },
    /// Without a rule the control port supplies the trigger.
    PreRoll {
        kind: PortKind,
        pre_roll: Duration,
        post_roll: Duration,
        max_buffered: usize,
        rule: Option<PacketRule>,
    },
    Scale {
        width: Option<u32>,
        mode: DisplayColorMode,
    },
    Meter {
        threshold_db: f32,
        sustained: Duration,
    },
}
impl PassNode {
    pub fn output(&self) -> PortKind {
        match self {
            Self::Filter(r) => r.kind(),
            Self::PreRoll { kind, .. } => *kind,
            Self::Scale { .. } | Self::Gate { .. } => PortKind::Video,
            Self::Meter { .. } => PortKind::Control,
            _ => PortKind::Audio,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SinkNode {
    Mp4,
    Wav,
    Aac,
    Mp3,
    Mjpeg,
    Png,
    Jpeg,
    Spectrum,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Source(SourceNode),
    Pass(PassNode),
    Sink(SinkNode),
}
impl Node {
    pub fn provides(&self, kind: PortKind) -> bool {
        match self {
            Self::Source(s) => s.provides(kind),
            Self::Pass(p) => p.output() == kind,
            Self::Sink(_) => false,
        }
    }
    fn accepts(&self, video: usize, audio: usize, control: usize) -> bool {
        let single = |kind| {
            (video, audio, control)
                == match kind {
                    PortKind::Video => (1, 0, 0),
                    PortKind::Audio => (0, 1, 0),
                    PortKind::Control => (0, 0, 1),
                }
        };
        match self {
            Self::Source(s) => {
                video + audio + control == 0
                    && match s {
                        SourceNode::ExternalControl { target } => {
                            target.starts_with("system.") && target.len() > 7
                        }
                        SourceNode::ScreenCapture { interval, .. } => !interval.is_zero(),
                        _ => true,
                    }
            }
            Self::Sink(SinkNode::Mp4) => {
                video <= 1 && audio <= 1 && video + audio >= 1 && control == 0
            }
            Self::Sink(SinkNode::Mjpeg | SinkNode::Png | SinkNode::Jpeg) => single(PortKind::Video),
            Self::Sink(_) => single(PortKind::Audio),
            Self::Pass(p) => match p {
                PassNode::Mix { gains } => {
                    video + control == 0
                        && audio >= 2
                        && audio == gains.len()
                        && gains.iter().all(|g| g.is_finite())
                }
                PassNode::Gain { linear } => single(PortKind::Audio) && linear.is_finite(),
                PassNode::Duck {
                    floor_db,
                    attack,
                    release,
                } => {
                    (video, audio, control) == (0, 1, 1)
                        && floor_db.is_finite()
                        && *floor_db <= 0.0
                        && !attack.is_zero()
                        && !release.is_zero()
                }
                PassNode::Scale { width, .. } => single(PortKind::Video) && *width != Some(0),
                PassNode::Meter {
                    threshold_db,
                    sustained,
                } => single(PortKind::Audio) && threshold_db.is_finite() && valid_span(*sustained),
                PassNode::Gate { .. } => (video, audio, control) == (1, 0, 1),
                PassNode::Filter(rule) => single(rule.kind()) && valid_rule(rule),
                PassNode::PreRoll {
                    kind,
                    rule,
                    pre_roll,
                    post_roll,
                    ..
                } => {
                    (*kind == PortKind::Audio || *kind == PortKind::Video)
                        && video == usize::from(*kind == PortKind::Video)
                        && audio == usize::from(*kind == PortKind::Audio)
                        && control == usize::from(rule.is_none())
                        && valid_span(*pre_roll)
                        && valid_span(*post_roll)
                        && rule
                            .as_ref()
                            .is_none_or(|r| r.kind() == *kind && valid_rule(r))
                }
            },
        }
    }
}
fn valid_span(d: Duration) -> bool {
    d.subsec_nanos().is_multiple_of(1000) && d.as_micros() <= i64::MAX as u128
}
fn valid_rule(r: &PacketRule) -> bool {
    match r {
        PacketRule::RmsAbove(x) | PacketRule::MotionAbove(x) => x.is_finite(),
        _ => true,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaGraph {
    /// A node's index is its stable identifier within this graph.
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub take: Option<usize>,
    pub within: Option<Duration>,
    pub hw: HardwareAccel,
    pub bitrate_kbps: Option<u32>,
}
pub(crate) fn invalid(message: impl Into<String>) -> S2Error {
    S2Error::Parse {
        message: message.into(),
        hint: "Check media graph sources, pass inputs and sink slots.".into(),
    }
}

impl MediaGraph {
    pub fn add(&mut self, node: Node) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(node);
        id
    }
    pub fn connect(&mut self, from: NodeId, to: NodeId, kind: PortKind) {
        self.edges.push(Edge {
            from: PortRef::new(from, kind),
            to: PortRef::new(to, kind),
        });
    }
    /// Wire each available track directly. An explicit replacement selects
    /// the audio producer without opening the bundle's unused audio track.
    pub fn connect_bundle(
        &mut self,
        source: NodeId,
        sink: NodeId,
        audio_override: Option<NodeId>,
    ) -> Result<(), S2Error> {
        let Some(Node::Sink(output)) = self.nodes.get(sink) else {
            return Err(invalid("unknown sink"));
        };
        let Some(input) = self.nodes.get(source) else {
            return Err(invalid("unknown source"));
        };
        let video = input.provides(PortKind::Video)
            && matches!(
                output,
                SinkNode::Mp4 | SinkNode::Png | SinkNode::Jpeg | SinkNode::Mjpeg
            );
        let audio = (audio_override.is_some() || input.provides(PortKind::Audio))
            && !matches!(output, SinkNode::Png | SinkNode::Jpeg | SinkNode::Mjpeg);
        if video {
            self.connect(source, sink, PortKind::Video);
        }
        if audio {
            self.connect(audio_override.unwrap_or(source), sink, PortKind::Audio);
        }
        Ok(())
    }
    pub fn is_finite(&self) -> bool {
        let mut finite = false;
        for id in self.upstream(false) {
            match self.nodes.get(id) {
                Some(Node::Source(SourceNode::FileMedia {
                    loop_media: false, ..
                })) => finite = true,
                Some(Node::Source(
                    SourceNode::LiveAudio { .. }
                    | SourceNode::ScreenCapture { .. }
                    | SourceNode::FileMedia {
                        loop_media: true, ..
                    },
                )) => return false,
                _ => {}
            }
        }
        finite
    }

    pub fn validate(&self) -> Result<(), S2Error> {
        self.order().map(drop)
    }
    pub(crate) fn order(&self) -> Result<Vec<NodeId>, S2Error> {
        let n = self.nodes.len();
        let mut counts = vec![[0usize; 3]; n];
        let mut successors = vec![Vec::new(); n];
        let mut seen = HashSet::new();
        for e in &self.edges {
            let Some(src) = self.nodes.get(e.from.node) else {
                return Err(invalid("unknown upstream node"));
            };
            let Some(slots) = counts.get_mut(e.to.node) else {
                return Err(invalid("unknown downstream node"));
            };
            let Some(kind) = [PortKind::Video, PortKind::Audio, PortKind::Control]
                .into_iter()
                .find(|k| k.name() == e.from.port && k.name() == e.to.port && src.provides(*k))
            else {
                return Err(invalid(format!("unknown or mismatched ports on {e:?}")));
            };
            if !seen.insert(e) {
                return Err(invalid("duplicate media edge"));
            }
            slots[kind as usize] += 1;
            successors[e.from.node].push(e.to.node);
        }
        let mut degree = Vec::with_capacity(n);
        let mut ready = VecDeque::new();
        let mut sinks = 0;
        for (id, node) in self.nodes.iter().enumerate() {
            let [v, a, c] = counts[id];
            if !node.accepts(v, a, c) {
                return Err(invalid(format!(
                    "invalid media inputs or settings at node {id} ({v} video, {a} audio, {c} control)"
                )));
            }
            if matches!(node, Node::Sink(_)) {
                sinks += 1
            } else if successors[id].is_empty() {
                return Err(invalid(format!("disconnected node {id}")));
            }
            degree.push(v + a + c);
            if v + a + c == 0 {
                ready.push_back(id);
            }
        }
        if sinks != 1 {
            return Err(invalid("a media graph requires exactly one sink"));
        }
        let mut order = Vec::with_capacity(n);
        while let Some(id) = ready.pop_front() {
            order.push(id);
            for &next in &successors[id] {
                degree[next] -= 1;
                if degree[next] == 0 {
                    ready.push_back(next);
                }
            }
        }
        if order.len() != n {
            return Err(invalid("cycle in media graph"));
        }
        Ok(order)
    }

    /// Data edges drive completion. Control edges also participate in authorization.
    pub(crate) fn upstream(&self, include_controls: bool) -> HashSet<NodeId> {
        let mut parents = vec![Vec::new(); self.nodes.len()];
        for e in &self.edges {
            if !include_controls && e.from.port == "control" {
                continue;
            }
            if let Some(inputs) = parents.get_mut(e.to.node) {
                inputs.push(e.from.node);
            }
        }
        let mut stack: Vec<_> = self
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| matches!(n, Node::Sink(_)).then_some(i))
            .collect();
        let mut visited = HashSet::new();
        while let Some(i) = stack.pop() {
            if visited.insert(i)
                && let Some(inputs) = parents.get(i)
            {
                stack.extend(inputs)
            }
        }
        visited
    }

    /// Follow every edge backwards, including controls. Preserve declaration
    /// order so policy denials are deterministic across equivalent traversals.
    pub fn policy_targets(&self) -> Vec<String> {
        let visited = self.upstream(true);
        let mut targets = HashSet::new();
        self.nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                if visited.contains(&i)
                    && let Node::Source(s) = n
                {
                    let key = s.policy_target();
                    targets.insert(key.clone()).then_some(key)
                } else {
                    None
                }
            })
            .collect()
    }
}
