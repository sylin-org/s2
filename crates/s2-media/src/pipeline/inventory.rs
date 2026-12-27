//! Per-worker metadata only. The hub never exposes its graph keys or source identifiers.
use super::*;
use s2_spec::context::desktop::MediaPipelineRecord;
use std::sync::atomic::AtomicU64;

pub(super) struct Stats {
    id: u64,
    sink: SinkNode,
    node_count: u64,
    targets: Vec<String>,
    dropped: AtomicU64,
    gain: AtomicU64,
    ducks: bool,
}

impl Stats {
    pub fn new(runtime: &MediaGraphRuntime) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let graph = runtime.graph();
        let sink = graph
            .nodes
            .iter()
            .find_map(|n| match n {
                Node::Sink(s) => Some(*s),
                _ => None,
            })
            .expect("validated sink");
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            sink,
            node_count: graph.nodes.len() as u64,
            targets: graph.policy_targets(),
            dropped: AtomicU64::new(0),
            gain: AtomicU64::new(0),
            ducks: runtime.duck_gain_db().is_some(),
        }
    }
    pub fn lagged(&self, n: u64) {
        self.dropped.fetch_add(n, Ordering::Relaxed);
    }
    pub fn update(&self, runtime: &MediaGraphRuntime) {
        if self.ducks
            && let Some(db) = runtime.duck_gain_db()
        {
            self.gain.store(db.to_bits(), Ordering::Relaxed);
        }
    }
}

impl MediaPipelineHub {
    /// Only materialize rows for workers whose inputs the caller can access.
    pub fn inventory(&self, authorized: impl Fn(&str) -> bool) -> Vec<MediaPipelineRecord> {
        let mut handles: Vec<_> = self
            .pipelines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        handles.extend(
            self.finite_pipelines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .cloned(),
        );
        let mut rows = Vec::new();
        for weak in handles {
            let Some(active) = weak.upgrade() else {
                continue;
            };
            let stats = &active.stats;
            if !stats.targets.iter().all(|t| authorized(t)) {
                continue;
            }
            let count = active
                .tx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .map_or(0, broadcast::Sender::receiver_count);
            if count == 0 {
                continue;
            }
            rows.push(MediaPipelineRecord {
                id: format!("pipeline-{}", stats.id),
                sink_format: format!("{:?}", stats.sink).to_ascii_lowercase(),
                node_count: stats.node_count,
                dropped_frames: stats.dropped.load(Ordering::Relaxed),
                duck_gain_db: stats
                    .ducks
                    .then(|| f64::from_bits(stats.gain.load(Ordering::Relaxed))),
                subscriber_count: count as u64,
            });
        }
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        rows
    }
}
