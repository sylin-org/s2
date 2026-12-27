//! A single demand-driven worker per authorized graph.
use super::*;

/// Read an authorized OS observation. An unavailable observation closes the
/// stream instead of treating unknown as false (which could open a gate).
pub type ControlReader = Box<dyn FnMut(&str) -> Result<bool, S2Error> + Send>;

#[derive(Clone)]
pub(super) struct Controls {
    slots: Arc<Mutex<HashMap<NodeId, Option<f32>>>>,
    managed: bool,
}
impl Controls {
    pub fn new(graph: &MediaGraph, managed: bool) -> Self {
        let slots = graph
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                matches!(n, Node::Source(SourceNode::ExternalControl { .. })).then_some((i, None))
            })
            .collect();
        Self {
            slots: Arc::new(Mutex::new(slots)),
            managed,
        }
    }
    pub fn set(&self, id: NodeId, value: f32) -> Result<(), S2Error> {
        if self.managed || !value.is_finite() {
            return Err(S2Error::Adapter("invalid or managed control".into()));
        }
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slots
            .get_mut(&id)
            .ok_or_else(|| S2Error::Adapter("unknown external control".into()))? = Some(value);
        Ok(())
    }
}
pub(super) struct Observations {
    pub controls: Controls,
    pub reader: Option<ControlReader>,
    pub stats: Arc<Stats>,
}
impl Observations {
    fn attach(
        &mut self,
        graph: &MediaGraph,
        arrivals: &mut Vec<(NodeId, Packet)>,
    ) -> Result<(), S2Error> {
        let Some(pts_us) = arrivals.iter().map(|(_, p)| p.pts_us()).min() else {
            return Ok(());
        };
        let slots = self
            .controls
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (&id, &manual) in slots.iter() {
            let Node::Source(SourceNode::ExternalControl { target }) = &graph.nodes[id] else {
                unreachable!()
            };
            let level = match &mut self.reader {
                Some(read) => f32::from(read(target)?),
                None => match manual {
                    Some(level) => level,
                    None => continue,
                },
            };
            arrivals.push((id, Packet::Control { pts_us, level }));
        }
        Ok(())
    }
}

pub(super) fn start_worker(
    adapter: Arc<dyn MediaAdapter>,
    hub: &AudioTapHub,
    mut runtime: MediaGraphRuntime,
    tx: PipelineTx,
    force: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    mut observations: Observations,
) -> WorkerLaunchResult {
    let graph = runtime.graph();
    let mut inputs = Inputs::open(graph, adapter.clone(), hub)?;
    let mut output = Output::open(&inputs, adapter, graph, tx, stop)?;
    let init = std::mem::take(&mut output.init);
    let mime = output.mime;
    let encoder = output.encoder.clone();
    let within = graph.within;
    let join = std::thread::Builder::new()
        .name("s2-media-graph".into())
        .spawn(move || {
            let mut run = || -> Result<(), S2Error> {
                let start = Instant::now();
                let mut arrivals = Vec::new();
                let mut request = false;
                while !output.done() && within.is_none_or(|limit| start.elapsed() < limit) {
                    let refresh = force.swap(false, Ordering::AcqRel);
                    request |= refresh;
                    inputs.poll(start.elapsed(), refresh, &mut runtime, &mut arrivals)?;
                    if inputs.lagged > 0 {
                        observations
                            .stats
                            .lagged(std::mem::take(&mut inputs.lagged));
                    }
                    let finished = inputs.finished();
                    if !arrivals.is_empty() || finished {
                        observations.attach(runtime.graph(), &mut arrivals)?;
                        let packets = runtime.process(arrivals.drain(..))?;
                        observations.stats.update(&runtime);
                        for mut packet in packets {
                            if let Packet::Video(p) = &mut packet {
                                p.keyframe_hint |= request;
                                request = false;
                            }
                            output.accept(packet)?;
                            if output.done() {
                                break;
                            }
                        }
                        if finished {
                            return output.finish();
                        }
                    } else {
                        // No ready capture. Bound cancellation latency even when a
                        // device is silent. Last unsubscribe also unparks us.
                        let elapsed = start.elapsed();
                        let delay = inputs.idle_delay(elapsed);
                        std::thread::park_timeout(
                            within.map_or(delay, |d| delay.min(d.saturating_sub(elapsed))),
                        );
                    }
                }
                if !output.done() {
                    output.finish()?
                }
                Ok(())
            };
            if let Err(e) = run() {
                output.error(e)
            }
        })
        .map_err(|e| S2Error::Adapter(format!("failed to launch graph worker: {e}")))?;
    Ok((init, mime, encoder, join))
}
