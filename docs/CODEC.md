# S² Hot Query Codec (`linqr-codec`)

S² boots **one** immutable, lock-free [`linqr-codec`](../../LinqR/adapters/linqr-codec/README.md) engine once per process (`OnceLock<Arc<HotCodecCache>>`) and shares it across CLI, HTTP, SSE, Multipart, and MCP.

- **`linqr` core stays 100% pure** (`no tokio`, `no serde`, `no HTTP`, `no MIME`)—focused strictly on relational algebra, `Permit` governance, and multi-backend execution.
- **`linqr-codec` owns the open, reusable codec engine**: full LinqR relational grammar (`where`, `orderby`, `select`, `distinct`, `skip`, `take`, `count`, `exists`), boot-time keyword collision checks, bidirectional formatting, `HotCodecCache` with `policy_epoch` invalidation, and zero-dependency binary wire encoders (CBOR, CBOR-Seq, Protobuf v3, and live `.proto3` schema synthesis).
- **S² owns a declarative bootloader** ([`crates/s2-engine/src/codec.rs`](../crates/s2-engine/src/codec.rs)) registering all **17 `#[derive(Queryable)]` entities** (core domains, Tier-0 capability collections, media frames, and `system.events`) and **13 host clauses** (`details`, `changes_only`, `dry_run`, `as`, `every`, `within`, `width=`, `mode=`, `compression=`, `bins=`, `channels=`, `layout=`, `having`).

---

## How to Build Your Own Hot LinqR Codec

```rust
use linqr_codec::{Codec, HotCodecCache};
use std::sync::{Arc, OnceLock};

static CODEC: OnceLock<Arc<HotCodecCache>> = OnceLock::new();

pub fn my_codec() -> &'static Arc<HotCodecCache> {
    CODEC.get_or_init(|| {
        let codec = Codec::builder()
            .entity::<ProcessRecord>("processes")
            .entity::<ServiceRecord>("services")
            .entity_with_aliases::<ServiceDependency>("dependencies", &["deps"])
            .flag("details", &["--details"])
            .keyword("as", &["--as", "format"])
            .keyword("every", &["--every", "interval"])
            .kv("compression", &["--compression"])
            .clause_values("compression", &["auto", "lossless", "lossy", "none"])
            .nested_query("having", &[])
            .build()
            .expect("static dialect must never collide with LinqR keywords");

        Arc::new(HotCodecCache::new(codec, 256))
    })
}
```

Once booted:
- `decode_hot(entity, query, policy_epoch)` compiles text into `(WireQuery, ClauseBag)` once and serves repeat HTTP polls, fleet queries, and watch subscriptions straight from memory.
- Flipping any ring in `Settings → Policy` bumps `policy_epoch`, invalidating stale cached decodes instantly.
- `codec.describe()` exports the live grammar manifest; `GET /api/describe/codec` exposes it alongside live cache telemetry (`hits`, `misses`, `entries`, `hit_rate`) and detected display encoders.

---

## First-Class Wire Outputs (`as <format>` & `Accept:`)

Every queryable S² domain and watch stream supports zero-dependency wire negotiation via `as <format>` (CLI/Exec), `?as=<format>` (HTTP), or the `Accept:` header:

| Format | Clause / Alias | MIME Type | Notes |
|---|---|---|---|
| **JSON** | `as json` *(default)* | `application/json` | Human & AI agent default |
| **NDJSON** | `as ndjson` | `application/x-ndjson` | 1 JSON object per line for `jq`/pipes |
| **CBOR** | `as cbor` | `application/cbor` | RFC 8949 binary twin of JSON (zero Base64) |
| **CBOR Sequences** | `as cbor-seq` | `application/cbor-seq` | RFC 8742 streaming binary frames (ESP8266/IoT friendly) |
| **Protobuf v3** | `as protobuf` / `as pb` | `application/x-protobuf` | Schema-driven 1-based field tags, zero `protoc` |
| **Proto3 Schema** | `as proto` | `text/x-protobuf` | Live synthesized `syntax = "proto3";` from LinqR `Schema` |
| **SSE** | `as sse` | `text/event-stream` | Typed `snapshot`/`added`/`changed`/`removed`/`heartbeat`/`done` events |
| **Multipart Stream** | `as multipart` / `as mjpeg` | `multipart/x-mixed-replace` | Zero-Base64 live screen frames + `X-S2-*` physics headers |
| **Image** | `as png` / `as jpeg` | `image/png`, `image/jpeg` | Direct display capture image bytes |

### CLI Examples

```powershell
# Binary Protobuf v3 & CBOR straight from any LinqR query
s2 processes orderby working_set_mb desc take 10 as protobuf --out procs.pb
s2 services where status=up select id,status as cbor --out svcs.cbor

# Synthesize a valid proto3 schema directly from LinqR's #[derive(Queryable)] Schema
s2 describe processes as proto
s2 describe events as proto

# Display capture with hardware-first compression ladder
s2 get screen.capture --out capture.png                                # compression=auto (lossless PNG)
s2 get screen.capture/mon-2 width=256 compression=lossy --out mon2.jpg # OS native JPEG (e.g. windows/wic-jpeg)
s2 get screen.preview --out preview.png                                # compact 320px thumbnail alias

# Live zero-Base64 multipart screen stream with motion gate & Hz cadence
s2 watch screen.capture width=256 compression=lossy where motion gt 0.01 every 60hz as multipart/x-mixed-replace
```

### HTTP Examples

```bash
# Live codec manifest + hot cache stats + display encoder ladder (also in Settings -> Daemon & safety)
curl http://127.0.0.1:7722/api/describe/codec

# Live generated .proto3 contract for any registered S² entity (17 entities)
curl http://127.0.0.1:7722/api/describe/proto/processes
curl http://127.0.0.1:7722/api/describe/proto/events

# Binary Protobuf / CBOR over HTTP (via ?as= or Accept:)
curl -H "Accept: application/x-protobuf" "http://127.0.0.1:7722/api/this/processes?take=5" --output procs.pb
curl "http://127.0.0.1:7722/api/this/processes?take=5&as=cbor" --output procs.cbor

# Zero-JS live screen stream (works directly in <img src="...">, OBS, VLC, Home Assistant)
# http://127.0.0.1:7722/api/watch/screen.capture?width=256&compression=lossy&every=60hz&as=multipart/x-mixed-replace
# Per-monitor stream:
# http://127.0.0.1:7722/api/watch/screen.capture/mon-1?width=320&compression=lossy&every=30hz&as=multipart/x-mixed-replace
```

---

## Hardware-First Display Compression Ladder (`compression=`)

S² probes host image codecs honestly and falls back cleanly to zero-dependency `#![forbid(unsafe_code)]` Rust:

| Setting | Strategy | Windows (`leo-desktop-01`, `256×144`) | Linux |
|---|---|---|---|
| `compression=auto` *(default)* | **Lossless by default** (OS PNG → pure-Rust Sub+Deflate PNG) | `windows/wic-png` (~21 KB) | `rust/deflate-png` |
| `compression=lossless` | Forced lossless PNG | `windows/wic-png` (~21 KB) | `rust/deflate-png` |
| `compression=lossy` *(or `as jpeg`)* | OS SIMD JPEG → `rust/deflate-png` fallback | `windows/wic-jpeg` (~5–7 KB) | `cjpeg` / `ffmpeg` / `convert` → `rust/deflate-png` |
| `compression=none` | Uncompressed stored-block PNG (`<0.1 ms` encode) | `rust/raw-png` (~111 KB) | `rust/raw-png` |

Every stream frame is backed by the demand-activated **`DisplayCaptureHub`** (shared capture+encode across subscribers, **0% idle CPU** when zero viewers are connected) and reports its exact encoder and frame physics via `X-S2-Encoder`, `X-S2-Motion`, `X-S2-Changed-Pct`, `X-S2-Luma`, and `X-S2-Dominant-Color` (multipart/HTTP) or `frame.encoder` (SSE/JSON).

### 60 Hz Hardware Pipeline & Verified 4K Benchmarks (`leo-desktop-01`, `3840×2160 → 256×144`)

On Windows, S² captures directly from **DXGI Desktop Duplication** and downscales in VRAM with **`ID3D11VideoContext::VideoProcessorBlt`** (147 KB readback instead of 33 MB = **`0.115 ms/iter`** active; **`0.004 ms/iter`** zero-work static frames on `DXGI_ERROR_WAIT_TIMEOUT`; rebuild-only-on-`DXGI_ERROR_ACCESS_LOST`; hot thread-local `IWICImagingFactory`; scoped `timeBeginPeriod(1)`):

| Stream Target | Measured Cadence | Bandwidth | Notes |
|---|---|---|---|
| CLI `every 15hz` (`windows/wic-jpeg`) | **`15.3 fps`** | `96.6 KB/s` | Zero-Base64 `multipart/x-mixed-replace` |
| CLI `every 30hz` (`windows/wic-jpeg`) | **`30.1 fps`** | `195.7 KB/s` | DXGI + GPU `VideoProcessorBlt` |
| CLI `every 60hz` (`windows/wic-jpeg`) | **`60.2 fps`** | `391.2 KB/s` | Steady-state 60 Hz |
| Browser `#live` (all **5 streams** simultaneously) | **`60.7 fps`** Screen Preview (**`122.6 fps`** aggregate) | `449.0 KB/s` (`480.0 KB/s` aggregate) | `<canvas>` `createImageBitmap` (`7.0 KB/frame`) |
