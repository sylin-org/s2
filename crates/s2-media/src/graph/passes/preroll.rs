use super::*;
use linqr::{Queryable, ir::Rule};
use linqr_stream::{PreRoll, PreRollBatch, PreRollInput, PreRollTracker};

pub struct PreRollPass<T: Queryable>(PreRollTracker<T>);
impl<T: Queryable> PreRollPass<T> {
    pub fn new(
        pre: Duration,
        post: Duration,
        capacity: usize,
        rule: Option<Rule<T>>,
    ) -> Result<Self, S2Error> {
        let tracker = match rule {
            Some(rule) => PreRollTracker::new(pre, post, capacity, rule),
            None => PreRollTracker::external(pre, post, capacity),
        };
        Ok(Self(tracker.map_err(failure)?))
    }
    pub fn stream<S: Stream>(self, packets: S) -> PreRoll<S, T>
    where
        S::Item: Into<PreRollInput<T>>,
    {
        PreRoll::new(packets, self.0)
    }
    pub fn push(&mut self, pts_us: u64, row: T, trigger: bool) -> Result<PreRollBatch<T>, S2Error> {
        self.0
            .push(PreRollInput::Arrival {
                at: timestamp(pts_us)?,
                row,
                trigger,
            })
            .map_err(failure)
    }
}
