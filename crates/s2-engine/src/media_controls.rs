//! Demand-scoped sidechain observations. No audio data or session identities
//! leave the provider, only the latest authorized boolean.
use crate::{
    S2Engine, S2Error,
    graph::{MediaGraph, Node, SourceNode},
    pipeline::ControlReader,
};
use s2_spec::PolicyVerb;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::Duration,
};

const LOCKED: &str = "system.session.locked";
const RECORDING: &str = "system.audio.recording.active";

impl S2Engine {
    pub(crate) fn authorize_media_target(&self, target: &str) -> Result<(), S2Error> {
        self.check_policy(
            target,
            PolicyVerb::Stream,
            self.caller_ring,
            self.caller_read_only,
        )?;
        if matches!(target, LOCKED | RECORDING) {
            self.check_policy(
                target,
                PolicyVerb::Read,
                self.caller_ring,
                self.caller_read_only,
            )?;
        }
        Ok(())
    }

    pub(crate) fn media_controls(
        &self,
        graph: &MediaGraph,
    ) -> Result<Option<ControlReader>, S2Error> {
        let mut recording = false;
        let mut locked = false;
        for node in &graph.nodes {
            if let Node::Source(SourceNode::ExternalControl { target }) = node {
                match target.as_str() {
                    LOCKED => locked = true,
                    RECORDING => recording = true,
                    _ => return Err(S2Error::Adapter("unsupported OS control".into())),
                }
            }
        }
        if !recording && !locked {
            return Ok(None);
        }
        let engine = self.clone();
        // Fail before opening media if the host cannot report the requested state.
        if locked {
            engine.observe(LOCKED)?;
        }
        let activity = recording
            .then(|| Activity::start(engine.clone()))
            .transpose()?;
        Ok(Some(Box::new(move |target| {
            if target == RECORDING
                && let Some(signal) = &activity
            {
                return signal.latest();
            }
            engine.observe(target)
        })))
    }

    fn observe(&self, target: &str) -> Result<bool, S2Error> {
        self.authorize_media_target(target)?;
        let value = match target {
            LOCKED => self.adapter.session_overview()?.locked,
            RECORDING => self.adapter.recording_active(),
            _ => None,
        };
        value.ok_or_else(|| S2Error::CapabilityUnavailable {
            namespace: target.into(),
            host: self.adapter.info().adapter_id,
            reason: "Current OS activity is unknown".into(),
            siblings: Vec::new(),
        })
    }
}

// Keep slow device enumeration off the PCM worker. One slot, no queued history.
// Dropping the worker cancels the next observation and joins the provider.
struct Activity {
    value: Arc<AtomicU8>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Activity {
    const UNKNOWN: u8 = 2;
    const STOP: u8 = 3;
    fn start(engine: S2Engine) -> Result<Self, S2Error> {
        let value = Arc::new(AtomicU8::new(u8::from(engine.observe(RECORDING)?)));
        let slot = value.clone();
        let worker = thread::Builder::new()
            .name("s2-recording-state".into())
            .spawn(move || {
                loop {
                    thread::park_timeout(Duration::from_millis(250));
                    let old = slot.load(Ordering::Acquire);
                    if old == Self::STOP {
                        break;
                    }
                    let next = engine.observe(RECORDING).map_or(Self::UNKNOWN, u8::from);
                    if slot
                        .compare_exchange(old, next, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                        || next == Self::UNKNOWN
                    {
                        break;
                    }
                }
            })
            .map_err(|e| S2Error::Adapter(e.to_string()))?;
        Ok(Self {
            value,
            worker: Some(worker),
        })
    }
    fn latest(&self) -> Result<bool, S2Error> {
        match self.value.load(Ordering::Acquire) {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(S2Error::Adapter(
                "Recording activity is no longer observable".into(),
            )),
        }
    }
}
impl Drop for Activity {
    fn drop(&mut self) {
        self.value.store(Self::STOP, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
