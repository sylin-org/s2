use super::*;
use futures_util::stream;
use linqr::{ir::Rule, prelude::*};
use linqr_stream::Feed;

/// Compile one rule for a live feed or apply it directly during synchronous replay.
pub struct FilterPass<T: Queryable>(pub Rule<T>);
impl<T: Queryable> FilterPass<T> {
    pub fn stream(self, packets: impl Stream<Item = T>) -> impl Stream<Item = Result<T, S2Error>> {
        let rows = Feed::new(packets).query(self.0.test()).rows();
        stream::try_unfold(rows, |mut rows| async move {
            let next = rows.next().await.map_err(failure)?;
            Ok(next.map(|packet| (packet, rows)))
        })
    }
    pub fn accept(&self, packet: T) -> Result<Option<T>, S2Error> {
        Ok(self.0.matches(&packet).map_err(failure)?.then_some(packet))
    }
}
