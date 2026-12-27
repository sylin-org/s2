//! The same packet executor drives explicit replay and subscribed sources.
use super::{passes::*, *};
use linqr::{ir::Rule, prelude::*};
use s2_spec::S2Error;
use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub enum Packet {
    Audio(AudioPacket),
    Video(VideoPacket),
    Control { pts_us: u64, level: f32 },
}
impl Packet {
    pub fn kind(&self) -> PortKind {
        match self {
            Self::Audio(_) => PortKind::Audio,
            Self::Video(_) => PortKind::Video,
            Self::Control { .. } => PortKind::Control,
        }
    }
    pub fn pts_us(&self) -> u64 {
        match self {
            Self::Audio(p) => p.pts_us,
            Self::Video(p) => p.pts_us,
            Self::Control { pts_us, .. } => *pts_us,
        }
    }
    fn validate(&self) -> Result<(), S2Error> {
        match self {
            Self::Video(p)
                if p.width == 0
                    || p.height == 0
                    || !p.rgb.len().is_multiple_of(3)
                    || (p.rgb.len() / 3) as u64 != u64::from(p.width) * u64::from(p.height) =>
            {
                Err(invalid("invalid RGB dimensions"))
            }
            Self::Audio(p)
                if p.channels == 0
                    || p.sample_rate_hz == 0
                    || !p.pcm.len().is_multiple_of(p.channels as usize) =>
            {
                Err(invalid("invalid PCM format"))
            }
            Self::Control { level, .. } if !level.is_finite() => Err(invalid("non-finite control")),
            _ => Ok(()),
        }
    }
}

fn audio_rule(rule: &PacketRule) -> Result<Rule<AudioPacket>, S2Error> {
    match *rule {
        PacketRule::Speaking => Ok(AudioPacket::rule(|p| p.speaking)),
        PacketRule::RmsAbove(db) => Ok(AudioPacket::rule(|p| p.rms_db > db)),
        _ => Err(invalid("expected an audio predicate")),
    }
}
fn video_rule(rule: &PacketRule) -> Result<Rule<VideoPacket>, S2Error> {
    match *rule {
        PacketRule::MotionAbove(m) => Ok(VideoPacket::rule(|p| p.motion > m)),
        _ => Err(invalid("expected a video predicate")),
    }
}

/// Use the actual RGB dimensions, including any upstream Scale pass. If
/// frames grow beyond the current memory budget, discard the old history
/// before accepting a frame at the new size.
struct VideoHistory {
    pre: std::time::Duration,
    post: std::time::Duration,
    capacity: usize,
    rule: Option<PacketRule>,
    history: PreRollPass<VideoPacket>,
}
impl VideoHistory {
    const MAX_BYTES: usize = 128 * 1024 * 1024;
    fn push(
        &mut self,
        p: VideoPacket,
        trigger: bool,
    ) -> Result<linqr_stream::PreRollBatch<VideoPacket>, S2Error> {
        let limit = Self::MAX_BYTES / p.rgb.len().max(1);
        if limit < self.capacity {
            self.capacity = limit;
            self.history = PreRollPass::new(
                self.pre,
                self.post,
                limit,
                self.rule.as_ref().map(video_rule).transpose()?,
            )?;
        }
        self.history.push(p.pts_us, p, trigger)
    }
}

enum Operator {
    Gain(GainPass),
    Mix(Mixer),
    Scale(ScalePass),
    Meter(Box<MeterPass>),
    Duck(DuckPass),
    Gate(bool),
    AudioFilter(Box<FilterPass<AudioPacket>>),
    VideoFilter(Box<FilterPass<VideoPacket>>),
    AudioHistory(Box<PreRollPass<AudioPacket>>),
    VideoHistory(Box<VideoHistory>),
}
impl Operator {
    fn compile(pass: &PassNode) -> Result<Self, S2Error> {
        Ok(match pass {
            PassNode::Gate { open_when } => Self::Gate(*open_when),
            PassNode::Gain { linear } => Self::Gain(GainPass(*linear)),
            PassNode::Scale { width, mode } => Self::Scale(ScalePass {
                width: *width,
                mode: *mode,
            }),
            PassNode::Meter {
                threshold_db,
                sustained,
            } => Self::Meter(Box::new(MeterPass::new(*threshold_db, *sustained)?)),
            PassNode::Duck {
                floor_db,
                attack,
                release,
            } => Self::Duck(DuckPass::new(*floor_db, *attack, *release)?),
            PassNode::Mix { gains } => Self::Mix(Mixer::new(gains)),
            PassNode::Filter(r) if r.kind() == PortKind::Audio => {
                Self::AudioFilter(Box::new(FilterPass(audio_rule(r)?)))
            }
            PassNode::Filter(r) => Self::VideoFilter(Box::new(FilterPass(video_rule(r)?))),
            PassNode::PreRoll {
                kind: PortKind::Audio,
                pre_roll,
                post_roll,
                max_buffered,
                rule,
            } => Self::AudioHistory(Box::new(PreRollPass::new(
                *pre_roll,
                *post_roll,
                *max_buffered,
                rule.as_ref().map(audio_rule).transpose()?,
            )?)),
            PassNode::PreRoll {
                pre_roll,
                post_roll,
                max_buffered,
                rule,
                ..
            } => Self::VideoHistory(Box::new(VideoHistory {
                pre: *pre_roll,
                post: *post_roll,
                capacity: *max_buffered,
                rule: rule.clone(),
                history: PreRollPass::new(
                    *pre_roll,
                    *post_roll,
                    *max_buffered,
                    rule.as_ref().map(video_rule).transpose()?,
                )?,
            })),
        })
    }
    fn apply(
        &mut self,
        input: Packet,
        signal: Option<f32>,
        out: &mut Vec<Packet>,
    ) -> Result<(), S2Error> {
        use Packet::*;
        match (self, input) {
            (Self::Gain(g), Audio(p)) => out.push(Audio(g.process(p)?)),
            (Self::Scale(s), Video(p)) => out.push(Video(s.process(p)?)),
            (Self::Meter(m), Audio(p)) => out.push(Control {
                pts_us: p.pts_us,
                level: f32::from(m.process(p)?),
            }),
            (Self::Duck(d), Audio(p)) => {
                d.update(p.pts_us, signal.unwrap_or_default())?;
                out.push(Audio(d.apply(p)?));
            }
            (Self::Gate(expected), Video(p)) => {
                if signal.is_some_and(|v| (v > 0.0) == *expected) {
                    out.push(Video(p));
                }
            }
            (Self::AudioFilter(f), Audio(p)) => out.extend(f.accept(p)?.map(Audio)),
            (Self::VideoFilter(f), Video(p)) => out.extend(f.accept(p)?.map(Video)),
            (Self::AudioHistory(h), Audio(p)) => out.extend(
                h.push(p.pts_us, p, signal.is_some_and(|v| v > 0.0))?
                    .map(|e| Audio(e.row)),
            ),
            (Self::VideoHistory(h), Video(p)) => out.extend(
                h.push(p, signal.is_some_and(|v| v > 0.0))?
                    .map(|e| Video(e.row)),
            ),
            _ => return Err(invalid("invalid packet for pass")),
        }
        Ok(())
    }
}

// Per-edge FIFOs absorb different capture block sizes. The clock track is
// never queued. Secondary lag is bounded to half a second per input.
struct Mixer {
    mix: MixPass,
    buffers: Vec<VecDeque<f32>>,
    next_pts: u64,
}
impl Mixer {
    fn new(gains: &[f32]) -> Self {
        Self {
            mix: MixPass {
                sample_rate_hz: 0,
                channels: 0,
                gains: gains.to_vec(),
            },
            next_pts: 0,
            buffers: vec![VecDeque::new(); gains.len()],
        }
    }
    fn process(
        &mut self,
        inputs: &[Edge],
        slots: &[Vec<Packet>],
        ended: &[bool],
        out: &mut Vec<Packet>,
    ) -> Result<(), S2Error> {
        let main = inputs.iter().position(|e| {
            !ended[e.from.node]
                || slots[e.from.node]
                    .iter()
                    .any(|p| matches!(p, Packet::Audio(_)))
        });
        if self.mix.channels == 0 {
            let Some(Packet::Audio(first)) = inputs
                .iter()
                .flat_map(|e| slots[e.from.node].iter())
                .find(|p| matches!(p, Packet::Audio(_)))
            else {
                return Ok(());
            };
            self.mix.sample_rate_hz = first.sample_rate_hz;
            self.mix.channels = first.channels;
        }
        let (rate, ch) = (self.mix.sample_rate_hz, self.mix.channels);
        // On a clock handoff consume the queued prefix before new packets.
        // At EOS the longest remaining tail determines the final block.
        let queued = match main {
            Some(i) => self.buffers[i].len(),
            None => self
                .buffers
                .iter()
                .map(VecDeque::len)
                .max()
                .unwrap_or_default(),
        };
        if queued > 0 {
            let rows = self
                .buffers
                .iter_mut()
                .map(|fifo| {
                    let count = queued.min(fifo.len());
                    AudioPacket::new(self.next_pts, rate, ch, fifo.drain(..count).collect())
                })
                .collect();
            out.push(Packet::Audio(self.mix.process(rows)?));
            self.next_pts = self
                .next_pts
                .saturating_add(queued as u64 / u64::from(ch) * 1_000_000 / u64::from(rate));
        }
        let Some(main) = main else { return Ok(()) };
        let clock = inputs[main].from.node;
        let limit = (rate as usize / 2) * ch as usize;
        for (i, e) in inputs.iter().enumerate() {
            if i == main {
                continue;
            }
            let fifo = &mut self.buffers[i];
            for input in &slots[e.from.node] {
                if let Packet::Audio(p) = input {
                    let p = align(p.clone(), rate, ch)?;
                    fifo.extend(p.pcm.iter().copied());
                    fifo.drain(..fifo.len().saturating_sub(limit));
                }
            }
        }
        for packet in &slots[clock] {
            let Packet::Audio(p) = packet else { continue };
            let mut p = align(p.clone(), rate, ch)?;
            p.pts_us = p.pts_us.max(self.next_pts);
            self.next_pts = p
                .pts_us
                .saturating_add(p.pcm.len() as u64 / u64::from(ch) * 1_000_000 / u64::from(rate));
            let rows = self
                .buffers
                .iter_mut()
                .enumerate()
                .map(|(i, fifo)| {
                    if i == main {
                        p.clone()
                    } else {
                        let count = p.pcm.len().min(fifo.len());
                        AudioPacket::new(p.pts_us, rate, ch, fifo.drain(..count).collect())
                    }
                })
                .collect();
            out.push(Packet::Audio(self.mix.process(rows)?));
        }
        Ok(())
    }
}

struct Stage {
    id: NodeId,
    inputs: Vec<Edge>,
    op: Option<Operator>,
    signal: Option<f32>,
}

/// Compiled DAG with one persistent pass instance per node. A step supplies
/// zero or more source arrivals. Control updates at a timestamp precede its
/// data, independent of edge insertion order.
pub struct MediaGraphRuntime {
    graph: MediaGraph,
    stages: Vec<Stage>,
    slots: Vec<Vec<Packet>>,
    ended: Vec<bool>,
    consumers: Vec<usize>,
}
impl MediaGraphRuntime {
    pub fn new(graph: MediaGraph) -> Result<Self, S2Error> {
        let mut stages = Vec::new();
        let mut consumers = vec![0; graph.nodes.len()];
        let mut incoming = vec![Vec::new(); graph.nodes.len()];
        for id in graph.order()? {
            if matches!(graph.nodes[id], Node::Source(_)) {
                continue;
            }
            let op = match &graph.nodes[id] {
                Node::Pass(p) => Some(Operator::compile(p)?),
                _ => None,
            };
            stages.push(Stage {
                id,
                op,
                inputs: Vec::new(),
                signal: None,
            });
        }
        for &e in &graph.edges {
            consumers[e.from.node] += 1;
            incoming[e.to.node].push(e)
        }
        for stage in &mut stages {
            stage.inputs = std::mem::take(&mut incoming[stage.id]);
        }
        let n = graph.nodes.len();
        Ok(Self {
            graph,
            stages,
            slots: vec![Vec::new(); n],
            ended: vec![false; n],
            consumers,
        })
    }
    pub fn graph(&self) -> &MediaGraph {
        &self.graph
    }
    /// Multiplying cascaded duck gains is addition in dB.
    pub(crate) fn duck_gain_db(&self) -> Option<f64> {
        self.stages
            .iter()
            .filter_map(|s| match &s.op {
                Some(Operator::Duck(d)) => Some(d.gain_db()),
                _ => None,
            })
            .reduce(|a, b| a + b)
    }
    pub(crate) fn end_source(&mut self, id: NodeId) {
        self.ended[id] = true;
    }
    pub fn process(
        &mut self,
        arrivals: impl IntoIterator<Item = (NodeId, Packet)>,
    ) -> Result<Vec<Packet>, S2Error> {
        for slot in &mut self.slots {
            slot.clear()
        }
        for (id, packet) in arrivals {
            if !matches!(self.graph.nodes.get(id),Some(Node::Source(s)) if s.provides(packet.kind()))
            {
                return Err(invalid("packet does not match source"));
            }
            packet.validate()?;
            self.slots[id].push(packet);
        }
        for stage in &mut self.stages {
            let mut out = std::mem::take(&mut self.slots[stage.id]);
            self.ended[stage.id] = stage
                .inputs
                .iter()
                .filter(|e| e.from.port != "control")
                .all(|e| self.ended[e.from.node]);
            if let Some(Operator::Mix(mix)) = &mut stage.op {
                mix.process(&stage.inputs, &self.slots, &self.ended, &mut out)?;
            } else if let [edge] = stage.inputs.as_slice()
                && self.consumers[edge.from.node] == 1
            {
                // Move the single-consumer path. Only fan-out needs another handle.
                let source = &mut self.slots[edge.from.node];
                if stage.op.is_none() {
                    source.retain(|p| p.kind().name() == edge.from.port);
                    std::mem::swap(&mut out, source);
                } else if let Some(op) = &mut stage.op {
                    for input in source
                        .drain(..)
                        .filter(|p| p.kind().name() == edge.from.port)
                    {
                        op.apply(input, stage.signal, &mut out)?;
                    }
                }
            } else {
                let mut inputs = stage
                    .inputs
                    .iter()
                    .flat_map(|e| {
                        self.slots[e.from.node]
                            .iter()
                            .filter(move |p| p.kind().name() == e.from.port)
                    })
                    .collect::<Vec<_>>();
                inputs.sort_by_key(|p| (p.pts_us(), p.kind() != PortKind::Control));
                for input in inputs {
                    if let Packet::Control { level, .. } = input {
                        stage.signal = Some(*level);
                    } else if let Some(op) = &mut stage.op {
                        op.apply(input.clone(), stage.signal, &mut out)?;
                    } else {
                        out.push(input.clone())
                    }
                }
            }
            self.slots[stage.id] = out;
        }
        let sink = self.stages.last().expect("validated sink").id;
        let result = std::mem::take(&mut self.slots[sink]);
        for slot in &mut self.slots {
            slot.clear()
        }
        Ok(result)
    }
}
