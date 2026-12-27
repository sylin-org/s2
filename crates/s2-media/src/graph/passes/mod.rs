//! Buffer transforms and pull-driven stream operators.
use super::{AudioPacket, VideoPacket, invalid};
use futures_core::Stream;
use futures_util::StreamExt;
use s2_spec::S2Error;
use std::time::Duration;

mod duck;
mod filter;
mod gain;
mod mix;
mod preroll;
mod scale;
pub use duck::{DuckPass, MeterPass};
pub use filter::FilterPass;
pub use gain::GainPass;
pub use mix::MixPass;
pub(crate) use mix::align;
pub use preroll::PreRollPass;
pub use scale::ScalePass;

pub trait MediaPass<Input>: Sized {
    type Output;
    fn process(&mut self, input: Input) -> Result<Self::Output, S2Error>;
    fn stream(
        mut self,
        source: impl Stream<Item = Input>,
    ) -> impl Stream<Item = Result<Self::Output, S2Error>> {
        source.map(move |item| self.process(item))
    }
}

fn failure(error: impl std::fmt::Display) -> S2Error {
    S2Error::Adapter(format!("media pass: {error}"))
}
fn timestamp(pts_us: u64) -> Result<linqr::value::Timestamp, S2Error> {
    Ok(linqr::value::Timestamp::from_micros(
        i64::try_from(pts_us).map_err(failure)?,
    ))
}

#[cfg(test)]
mod tests;
