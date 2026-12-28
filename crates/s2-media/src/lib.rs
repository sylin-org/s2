#![forbid(unsafe_code)]

pub mod adapter;
pub mod display;
pub mod dsp;
#[cfg(feature = "ffmpeg")]
pub mod ffmpeg;
pub mod filter;
pub mod fixture;
pub mod fmp4;
pub mod graph;
pub mod pipeline;

pub use adapter::*;
pub use display::{DisplayCaptureSession, EncodedDisplayImage, RawDisplayImage};
pub use dsp::{AudioCaptureInfo, RawAudioChunk};
pub use pipeline::{
    AudioEncoderSession, EncodedAudioChunk, EncodedVideoChunk, VideoEncoderSession,
};

#[cfg(test)]
#[path = "../../test_support.rs"]
mod test_support;
