//! Typed media graph. Each edge names one output and one input slot.
mod ir;
mod lower;
pub use lower::{PipelinePass, Sidechain};
mod packets;
mod runtime;
pub use runtime::{MediaGraphRuntime, Packet};
pub mod passes;
pub use ir::*;
pub use packets::*;
#[cfg(test)]
mod tests;
