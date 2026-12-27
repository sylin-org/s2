# `s2-fleet`

Peer discovery, Koi verified member IPC, trust gating, and federated query fan-out for [S² (Semantic Substrate)](https://github.com/sylin-org/s2).

## What this crate owns

- **Peer Discovery:** Combines mDNS (`_s2._tcp.local.`) with optional [Koi](https://github.com/sylin-org/koi) 2.2 peer inventory (`KOI_URL`, `KOI_TOKEN_FILE`, `KOI_DISABLED=1`).
- **Strict Trust Boundaries:** Only authenticated Koi member transport confers `Mesh` identity; a failed verified connection never silently downgrades to plain HTTP.
- **Bounded Federated Queries:** Executes `s2 fleet/all ...` fan-out queries using `linqr-wire` v2 resource framing, bounded Hyper HTTP/1 pooling, and explicit per-host failure reporting.
- **Wake-on-LAN & Readiness:** Host suitability matching (`suitable inference vram=...`) and cached MAC wake workflows.

## Usage

Most users invoke fleet commands through the `s2` CLI (`s2 peer.inventory`, `s2 fleet/all doctor`, `s2 fleet/all host.card`). Embed `s2-fleet` directly to integrate S² fleet fan-out into a custom Rust binary.

## Links

- [S² Repository & Quickstart](https://github.com/sylin-org/s2#readme)
- [Fleet Queries & Koi Settings](https://github.com/sylin-org/s2/blob/main/docs/HOWTO.md#fleet-queries)
- [Security & Privacy Boundaries](https://github.com/sylin-org/s2/blob/main/SECURITY.md)
- License: Dual-licensed under MIT OR Apache-2.0
