# `s2-media`

Demand-driven audio capture, display capture, encoding, and composable LinqR media pipelines for [S² (Semantic Substrate)](https://github.com/sylin-org/s2).

Built with `#![forbid(unsafe_code)]` and wired into `s2-engine` as an optional feature (`default = ["media", "fleet"]`).

## Capabilities

- **Zero-Copy Queryable Packets:** `AudioPacket` and `VideoPacket` separate LinqR-queryable metadata (timestamps, RMS dB, peak levels, dimensions, motion scores) from raw byte payloads marked with `#[linqr(ignore)]`.
- **Typed `MediaGraph` DAG IR:** Validates bundled audio/video streams, explicit audio overrides, and data/sidechain edge policy propagation before starting capture.
- **Composable Passes:** Audio mixing (`mix`), smooth exponential ducking (`duck` + `MeterPass`), gain, filtering, bounded pre-roll triggers (`preroll`), metering, and scaling.
- **Demand-Driven Runtime:** Capture devices and encoders start only while a subscriber is attached and shut down cleanly on disconnect.

## Usage

Most users interact with `s2-media` through the `s2` CLI (`s2 watch playback.samples duck by recording.samples ...`). Embed `s2-engine` with `--no-default-features` if you want a minimal S² engine without media capture dependencies.

## Links

- [S² Repository & Quickstart](https://github.com/sylin-org/s2#readme)
- [Mixing, Ducking & Pre-Roll Recipes](https://github.com/sylin-org/s2/blob/main/docs/HOWTO.md#mix-and-duck-audio)
- License: Dual-licensed under MIT OR Apache-2.0
