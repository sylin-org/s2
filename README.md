# S² — Semantic Substrate

**Daemonless, single-binary semantic command, introspection, and reactive telemetry plane for Windows & Linux — built on Rust + `LinqR`.**

[![Rust 2024](https://img.shields.io/badge/Rust-Edition%202024%20(1.89%2B)-orange.svg)](Cargo.toml)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20Linux-blue.svg)](#workspace-architecture)
[![Memory Safety](https://img.shields.io/badge/Safety-%23!%5Bforbid(unsafe__code)%5D%20core-brightgreen.svg)](#workspace-architecture)
[![Ingest Planes](https://img.shields.io/badge/Ingest-CLI%20%7C%20Web%2FSSE%20%7C%202--Tool%20MCP-purple.svg)](#three-agnostic-ingest-planes-on-one-s2engine)
[![License](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-lightgrey.svg)](Cargo.toml)

[![S²-Bench #2: Cold Native Shell vs. S² Across Cloud & Local 24 GB GPU](bench/readme_bench_card.png)](bench/REMEDIATION_RESULTS.md)

*Live 4-vendor OS diagnosis & safe remediation benchmark on Windows 11 (`leo-desktop-01`, 77 logged runs): see [full scorecard](bench/REMEDIATION_RESULTS.md) and [raw data & command traces](bench/REMEDIATION_RAW_DATA.md).*

---

## Why S²? The Dual-Audience Trojan Horse

Modern workstations, homelabs, and autonomous agents drown in **accidental OS dialect friction** — `systemctl` vs. `rc-service` vs. Win32 SCM, `/proc` + `/sys` vs. SetupAPI/DXGI/IP Helper, fragile `awk`/`grep` pipes, and slow PowerShell/CIM subprocesses that hide physical cable bottlenecks and wake CPUs on polling loops.

S² pushes irreducible OS complexity behind compile-time native Rust adapters (`s2-adapter-windows`, `s2-adapter-linux`) and exposes one uniform, zero-quote **Intent & Topology Contract** northbound:

- **For Humans — Next-Gen `sysinfo` + `doctor` + Reactive Bus:** Zero background daemon, zero idle RAM, zero PowerShell/WMIC forks. Get a 1-turn triage card (`s2 this`), instant cross-domain hardware & service anomaly detection (`s2 doctor`), safe `--dry-run` blast-radius planning, and NDJSON/SSE streams for status bars and scripts.
- **For AI Agents (Frontier & 3B–8B / Flash Models) — Zero-Hallucination Substrate:** Cold, zero-I/O schema & intent discovery (`s2 describe`, `s2 ask`), zero-quote Shell-Native LINQ that survives every shell unescaped, 1-turn self-correcting enum errors, deterministic `--dry-run` safety receipts, and a **2-tool MCP surface in `<250` tokens**.

Every machine where a human installs `s2` for daily triage simultaneously becomes **100% Agent-Ready** out of the box.

---

## Live Output Showcase

Real, unedited output captured on a Windows 11 workstation (`leo-desktop-01`) with a single unprivileged `s2` invocation — zero PowerShell subprocesses, zero daemon:

### 1. Single-Turn Host Triage (`s2 this`)

```text
HOST TRIAGE: leo-desktop-01 (this)
  os           : Windows 11 Pro 26H2 (build 26300.10251, x86_64)
  cpu          : 12th Gen Intel(R) Core(TM) i7-12700KF (12c/20t) | load: 12.6%
  uptime       : 15h 47m 41s
  caller       : Leo (standard)
  dram         : 20.4 GiB / 63.8 GiB (31.9% used, 43.4 GiB free)
  gpu / vram   : AMD Radeon RX 7900 XTX | 768 MiB / 23.9 GiB (3.1% used, 23.2 GiB free)
  storage      : 4 volume(s) | 1.89 TB / 2.75 TB (68.7% used, 880.0 GB free)
  services     : 130/299 up
  processes    : 361 active
  sockets      : 54 listening (30 wildcard)
  capabilities : dxgi_vram, win32_scm, win32_scm_notify, setupapi_cfgmgr32, iphelper_sockets, ntfs_vss
  health       : ATTENTION (6 anomalies)
    [WARNING] [DEVICE_DRIVER_HEALTHY] devices/bt-10
      summary: Device `Intel(R) Wireless Bluetooth(R)` has degraded driver binding (Win32 problem_code=31: CM_PROB_FAILED_ADD: Windows cannot load the drivers required for this device)
      inspect: s2 device bt-10
    [WARNING] [DEVICE_LINK_FULL_SPEED] devices/net-0
      summary: Device `Realtek Gaming 2.5GbE Family Controller` on pcie negotiated 1000 Mbps below rated 2500 Mbps [1000 / 2500 Mbps]
      inspect: s2 devices where bus.bottlenecked
    [WARNING] [DEVICE_LINK_FULL_SPEED] devices/mon-2
      summary: Device `USB3.0 UHD HDMI Adapter` on usb_a negotiated 480 Mbps below rated 5000 Mbps [USB 2.0 High-Speed (480 / 5000 Mbps)]
      inspect: s2 devices where bus.bottlenecked
    [WARNING] [DEVICE_LINK_FULL_SPEED] devices/mon-3
      summary: Device `USB3.0 UHD HDMI Adapter` on usb_a negotiated 480 Mbps below rated 5000 Mbps [USB 2.0 High-Speed (480 / 5000 Mbps)]
      inspect: s2 devices where bus.bottlenecked
    [WARNING] [DEVICE_LINK_FULL_SPEED] devices/audio-9
      summary: Device `DisplayLink Audio` on usb_a negotiated 480 Mbps below rated 5000 Mbps [USB 2.0 High-Speed (480 / 5000 Mbps)]
      inspect: s2 devices where bus.bottlenecked
    ... 1 more; run `s2 doctor` for full audit
```

### 2. Compiled `LinqR` Policy Audit (`s2 doctor`)

Evaluates compiled `#[rules]` policies across every memory pool, storage volume, hardware link, listening socket, and autostart service in one pass:

```text
DOCTOR AUDIT: leo-desktop-01
  health  : ATTENTION (6 anomalies)
  checked : 495 entities across memory, storage, devices, sockets, services

FINDINGS (6):
  [WARNING] [DEVICE_DRIVER_HEALTHY] devices/bt-10
    summary: Device `Intel(R) Wireless Bluetooth(R)` has degraded driver binding (Win32 problem_code=31: CM_PROB_FAILED_ADD: Windows cannot load the drivers required for this device)
    inspect: s2 device bt-10
  [WARNING] [DEVICE_LINK_FULL_SPEED] devices/net-0
    summary: Device `Realtek Gaming 2.5GbE Family Controller` on pcie negotiated 1000 Mbps below rated 2500 Mbps [1000 / 2500 Mbps]
    inspect: s2 devices where bus.bottlenecked
  [WARNING] [DEVICE_LINK_FULL_SPEED] devices/mon-2
    summary: Device `USB3.0 UHD HDMI Adapter` on usb_a negotiated 480 Mbps below rated 5000 Mbps [USB 2.0 High-Speed (480 / 5000 Mbps)]
    inspect: s2 devices where bus.bottlenecked
  [WARNING] [DEVICE_LINK_FULL_SPEED] devices/mon-3
    summary: Device `USB3.0 UHD HDMI Adapter` on usb_a negotiated 480 Mbps below rated 5000 Mbps [USB 2.0 High-Speed (480 / 5000 Mbps)]
    inspect: s2 devices where bus.bottlenecked
  [WARNING] [DEVICE_LINK_FULL_SPEED] devices/audio-9
    summary: Device `DisplayLink Audio` on usb_a negotiated 480 Mbps below rated 5000 Mbps [USB 2.0 High-Speed (480 / 5000 Mbps)]
    inspect: s2 devices where bus.bottlenecked
  [WARNING] [SERVICE_NOT_CRASHED] services/MapsBroker
    summary: Autostart service `MapsBroker` (Downloaded Maps Manager) is down with non-zero exit_code=50 (The request is not supported.)
    inspect: s2 service MapsBroker
```

### 3. Transitive Blast-Radius Dry-Run (`s2 service RpcSs stop --dry-run`)

Before touching system state, S² computes the transitive running-dependent blast radius, elevation requirements, and native escape hatches:

```text
MUTATION RECEIPT: services/RpcSs stop [DRY-RUN]
  outcome       : planned_dry_run (converged: false)
  transition    : up -> up (expected: down)
  backend       : windows/win32-scm | elevation_required: true | elapsed: 0ms
  blast_radius  : 83 running dependent services [AppXSvc, Appinfo, Audiosrv, BFE, BTAGService, BrokerInfrastructure, BthAvctpSvc, CDPSvc, CodexSandboxService.OpenAI.Codex, CoreMessagingRegistrar, ... (+73 more)]
  message       : Dry-run plan: would invoke Win32 SCM `stop` on `RpcSs` (requires administrator elevation); blast radius: 83 running dependent(s) [AppXSvc, Appinfo, Audiosrv, BFE, BTAGService, BrokerInfrastructure, BthAvctpSvc, CDPSvc, +75 more]
  native_action : sc.exe stop RpcSs
  inspect       : sc.exe qc RpcSs
```

---

## Three Agnostic Ingest Planes on One `S2Engine`

Every query, policy audit, dry-run plan, and reactive watch lowers through the exact same `S2Engine` core — zero duplicated business logic across transports:

| Plane | Entrypoint | Highlights |
| :--- | :--- | :--- |
| **CLI** | `s2 ...` | **Zero-quote Shell-Native LINQ** (`where`, `having`, `orderby`, `skip`, `take`, `select`, `count`, `exists`, `also`, `then`) verified identical across `bash`, `zsh`, `fish`, `pwsh` 7, Windows `powershell.exe` 5.1, and `cmd.exe`. Add `--json` / `--compact` for deterministic JSON or 1-line NDJSON `watch` streams. |
| **Web / HTTP / SSE** | `s2 serve --port 7722` / `s2 launch` | Content-negotiated `GET /` serves the Sylin Night-Garden **Web Console** (`Cards · Live · Workbench · Connect · Ask · Settings · About`, with calm inline SVG glyphs and a 5-panel `#live` showcase) for browsers (`Accept: text/html`) and a self-describing JSON manifest for `curl` & agents. Exposes REST (`/api/this`, `/api/this/doctor`, `/api/this/capabilities`, `/api/this/ns/{*path}`, `/api/policy`, `/api/explain/{target}`, `/api/koi`, `/api/describe/{domain}`, `/api/describe/codec`, `/api/describe/proto/{entity}`, `/api/ask`, `/api/this/{domain}?q=...`), `POST /api/exec` (Shell-Native LINQ **or** `linqr-wire` JSON AST), `POST /api/query/{domain}`, Streamable HTTP MCP (`POST /mcp`), and live SSE / zero-Base64 `multipart/x-mixed-replace` / CBOR / Protobuf streams via `GET /api/watch/{domain}`. |
| **MCP (stdio & HTTP)** | `s2 mcp` / `POST /mcp` | JSON-RPC 2.0 server over local stdio (`s2 mcp`) **or** Streamable HTTP (`POST /mcp` on `s2 serve` and Koi Mesh HTTPS `https://s2.<machine>.internal/mcp`, respecting `--read-only`) exposing strictly **two tools** (`s2_discover` and `s2_exec`) in **`<250` tokens** (`<1,400` bytes total schema). |

---

## Tier-0 OS Capabilities & 4-Ring Privacy Control Plane

Beyond core host introspection, S² exposes native OS desktop and peripheral controls through hierarchical **dot + slash-key addressing** (`get` / `set` / `run` / `capabilities` / `describe`) with short authorized monikers (`audio`, `appearance`, `clock`/`time`, `clipboard`/`clip`, `display`/`screen`, `events`, `power`, `network`/`net`, `notify`):

| Namespace | Monikers | Native Controls & Capabilities |
| :--- | :--- | :--- |
| `system.audio` | `audio` | Master volume & mute, playback/recording device enumeration (`audio.devices/playback`, `audio.devices/recording`) & default switching (Win32 WASAPI Core Audio / Linux PipeWire & PulseAudio). |
| `system.appearance` | `appearance` | Dark/Light theme, wallpaper, background/foreground & accent colors (degrades cleanly on headless TTY Linux). |
| `system.clock` | `clock`, `time` | System time, timezone, and NTP sync (`s2 run clock.sync --dry-run`). |
| `system.clipboard` | `clipboard`, `clip` | MIME-agnostic text & binary clipboard (`s2 get clipboard.mime`, `s2 get clipboard image/png --out shot.png`, `s2 set clipboard a.jpg`, plus HTTP `Accept:` / `Content-Type:` negotiation). |
| `system.display` | `display`, `screen` | Monitor topology (`display.monitors` / `screen.monitors`), compact thumbnails (`screen.preview`, `width=320`), full & per-monitor capture (`screen.capture`, `screen.capture/<id>`, `width=32..=3840`, `mode=rgb\|gray`, `compression=auto\|lossless\|lossy\|none`). |

### 4-Ring Privacy & Exposure Control Plane (`Settings → Policy` & `~/.s2/policy.json`)

Every capability namespace is gated by a persistent 4-ring × 4-verb matrix (`off < local < mesh < lan` × `read | stream | write | run`), backed by anti-spoofing caller classification and `--read-only` write/run clamping:

- **Privacy-by-default built-ins:** `system.display.capture` & `system.display.preview` (`read=local`, `stream=local`), `system.audio.devices.recording` (`read=local`, `stream=local`), `system.clipboard` (`read=local`, `stream=off`), and `system.audio.spectrum` (`stream=mesh`).
- Inspect or tune rings live from **Settings → Policy** in the Web Console or via `GET/PUT /api/policy` — changing any ring bumps `policy_epoch` and invalidates cached codec plans instantaneously.

---

## Real-Time Media, 60 Hz Hardware Screen Capture & Unified OS Push Bus

S²'s reactive plane combines hardware-accelerated media hubs with native zero-polling OS event hooks — all **demand-activated** (**0% idle CPU** when zero subscribers are connected) and showcased live in the Web Console's **5-panel `#live` view** (`Audio Output`, `Audio Input / Mic`, `Host Metrics`, `Live OS Events` with auto-refreshing audio/monitor pickers, and `<canvas>` `createImageBitmap` `Screen Preview`):

- **Audio Spectrum FFT (`watch audio.spectrum`):** Pure-Rust 512-pt precomputed Hann/twiddle FFT (`3|8|16|24|32` log-spaced bins, `mono|stereo|quad|5.1|7.1|native`) backed by a shared `AudioTapHub` — measured at **0.23% CPU** for `32-bin stereo @ 60 fps` and **0.41% CPU** for `5× concurrent mixed @ 30 fps` (**0% idle**), with **self-healing re-attach** on Bluetooth/USB disconnect (`AUDCLNT_E_DEVICE_INVALIDATED`).
- **60 Hz Hardware-First Screen Capture (`watch screen.capture`):**
  - **Windows:** Hardware **DXGI Desktop Duplication** + on-GPU **`ID3D11VideoContext::VideoProcessorBlt`** (`3840×2160 → 256×144` in VRAM, 147 KB readback instead of 33 MB = **`0.115 ms/iter`**; **`0.004 ms/iter`** zero-work static frames on `DXGI_ERROR_WAIT_TIMEOUT`; rebuild-only-on-`DXGI_ERROR_ACCESS_LOST`; hot thread-local `IWICImagingFactory`; scoped `timeBeginPeriod(1)`).
  - **Linux (`#![forbid(unsafe_code)]`):** Headless auto-omission, Wayland (`grim` / `hyprctl` / `wlr-randr`) & X11 (`xrandr` / `import` / `ffmpeg`), and `cjpeg`/`ffmpeg`/`convert` JPEG ladder → pure-Rust Sub-filtered RFC-1951 deflate PNG (`rust/deflate-png`).
  - **Zero-Base64 `multipart/x-mixed-replace` + Shared `DisplayCaptureHub`:** Streams raw PNG/JPEG frames (`compression=auto` lossless `windows/wic-png` ~21 KB / `rust/deflate-png`, `lossy` `windows/wic-jpeg` ~5–7 KB, `none` `rust/raw-png` ~111 KB) with `X-S2-Encoder`, `X-S2-Motion`, `X-S2-Changed-Pct`, `X-S2-Luma`, and `X-S2-Dominant-Color` headers — directly consumable in `<img src="...">`, OBS, VLC, Home Assistant, or `<canvas>`.
- **Unified OS Push Event Bus (`watch system.events` / `watch events`):** Single `#[derive(Queryable)]` `SystemEventRecord` (`id`, `ts_ms`, `category`, `event`, `target`, `detail`, `source`) filterable with LinqR and powered by native 0%-polling hooks (Windows `IMMNotificationClient` for Bluetooth/USB audio hot-plug & default-switch + kernel `RegNotifyChangeKeyValue` for Dark/Light theme; Linux `pactl subscribe`), alongside direct Tier-0 collection watches (`watch audio.devices`, `watch display.monitors`, `watch appearance`, `watch clipboard`).

### Verified 4K Live Streaming Benchmarks (`leo-desktop-01`, `3840×2160 → 256×144`)

| Target / Workload | Measured Rate | Bandwidth / Cost | Notes |
| :--- | :--- | :--- | :--- |
| CLI `watch screen.capture ... every 15hz` | **`15.3 fps`** | `96.6 KB/s` | `windows/wic-jpeg`, zero-Base64 `multipart/x-mixed-replace` |
| CLI `watch screen.capture ... every 30hz` | **`30.1 fps`** | `195.7 KB/s` | `windows/wic-jpeg`, DXGI + GPU `VideoProcessorBlt` |
| CLI `watch screen.capture ... every 60hz` | **`60.2 fps`** | `391.2 KB/s` | Steady-state 60 Hz (`0.115 ms/iter` active, `0.004 ms/iter` static) |
| Browser `#live` (all **5 streams** simultaneously) | **`60.7 fps`** Screen Preview (**`122.6 fps`** aggregate) | `449.0 KB/s` (`480.0 KB/s` aggregate) | `windows/wic-jpeg` (`7.0 KB/frame`) into `<canvas>` via `createImageBitmap` |
| Audio FFT `32-bin stereo @ 60 fps` / `5× mixed @ 30 fps` | **`60 fps`** / **`5× 30 fps`** | **`0.23% CPU`** / **`0.41% CPU`** | Shared `AudioTapHub`, **0% idle CPU**, self-healing re-attach |

```bash
# Per-monitor portrait still capture & 60 Hz zero-Base64 live screen stream
s2 get screen.capture/mon-2 width=256 compression=lossy --out portrait.jpg
s2 watch screen.capture width=256 compression=lossy every 60hz as multipart/x-mixed-replace

# Live OS push event bus filtered with LinqR (Bluetooth/USB audio connect & disconnect)
s2 watch events where category=audio.device and (event=connect or event=disconnect)
```

---

## S² × Koi — Horizontal Mesh Meets Vertical Metal

S² and Koi follow a **"works alone, lights up together"** contract: S² carries **zero Cargo dependency on Koi** and works 100% standalone when Koi is absent. When a local Koi daemon is reachable over HTTP/JSON (`/v1/*` at `http://127.0.0.1:5641`, configurable via `S2_KOI_URL`, opt-out via `S2_NO_KOI=1` or `s2 serve --no-koi`), S² automatically bridges Koi's horizontal mesh with S²'s vertical OS telemetry:

- **Portless Trusted HTTPS & Mesh Offers (`s2 serve`):** Opportunistically publishes `https://s2.<machine>.<suffix>` (e.g. `https://s2.leo-desktop-01.internal`), registers `s2-web` (`_http._tcp`) and `s2-mcp` (`_mcp._tcp`) offers, and periodically reports `s2.doctor` readiness evidence — cleaning up automatically on shutdown.
- **Trust Provenance (`MachineCard.trust` & `https_url`):** `s2 lan cards` stamps each peer as `verified` (matched against Koi's signed Certmesh roster) or `ambient` (unverified mDNS) and exposes `https_url`. Filter signed fleet members directly with `s2 lan cards where trust=verified`.
- **Full-Stack Causal Trace (`s2 explain <target>` / `GET /api/explain/{target}`):** Joins Koi horizontal routing, catalog offers, and readiness (`[HORIZONTAL · KOI]`) with S² vertical listening sockets, owning processes, services, and `doctor` anomalies (`[VERTICAL · S²]`) in a single command (e.g. `s2 explain s2`, `s2 explain 7722`).
- **Combined Blast Radius:** `s2 service <id> <verb> --dry-run` enriches `MutationReceipt.horizontal_routes` with any Koi HTTPS routes riding on that host/port before you mutate state.
- **Streamable HTTP MCP (`POST /mcp`):** Alongside stdio `s2 mcp`, `s2 serve` exposes the identical 2-tool JSON-RPC 2.0 MCP surface (`s2_discover`, `s2_exec`) over HTTP and Koi Mesh HTTPS (`https://s2.<machine>.internal/mcp`), respecting `--read-only`.
- **Koi-Aware Web Console (`GET /api/koi`):** Shows a `koi · <space>.<suffix>` pill in the top ribbon; adds `VERIFIED`/`AMBIENT` badges, `Open HTTPS`, a collapsible list of Koi-verified machines without S², and `Horizontal routes on this metal` with 1-click `Explain` in **Cards**; adds `verified LAN` and `explain s2` presets plus an L-shaped trace renderer in **Workbench**; and surfaces `Koi Mesh & HTTP MCP` in **Connect**.

```bash
# Filter LAN fleet cards to Certmesh-verified peers
s2 lan cards where trust=verified

# Trace horizontal Koi routes + vertical sockets/processes/services/doctor in one pass
s2 explain s2
s2 explain 7722
```

---

## Workspace Architecture

S² is organized as a clean 7-crate Rust 2024 workspace (verified by **237 S² tests + 23 `linqr-codec` tests**) where `#![forbid(unsafe_code)]` is enforced everywhere outside isolated Win32 FFI modules in `s2-adapter-windows`:

| Crate | Role | Safety & Platform Notes |
| :--- | :--- | :--- |
| [`crates/s2-spec`](crates/s2-spec) | Canonical 4-archetype domain models, Tier-0 capability & `SystemEventRecord` contracts, 4-ring `CapabilityPolicy`, Stage-2 pure synthesis (`from_atom`), compiled `#[rules]` policies, `DomainDescriptor` schemas, and `MutationReceipt` / `S2StreamEvent` contracts. | `#![forbid(unsafe_code)]` · Platform-agnostic |
| [`crates/s2-engine`](crates/s2-engine) | `PlatformAdapter` trait, load-once `linqr-codec` `HotCodecCache` bootloader (`17 entities · 13 clauses`), Shell-Native LINQ parser, `then`/`also` batch executor, `LinqR` / `linqr-wire` query & `having` execution, demand-activated `AudioTapHub` & `DisplayCaptureHub`, cold `ask` resolver, `doctor` evaluator, and reactive `watch` engine. | `#![forbid(unsafe_code)]` · Platform-agnostic |
| [`crates/s2-adapter-windows`](crates/s2-adapter-windows) | Native Windows adapter using Win32, DXGI 1.4 Desktop Duplication + `ID3D11VideoContext::VideoProcessorBlt`, WIC, WASAPI (`IMMNotificationClient`), `RegNotifyChangeKeyValue`, SetupAPI/CfgMgr32, IP Helper, Toolhelp32, and SCM (`NotifyServiceStatusChangeW`) via `windows-rs`. Zero PowerShell/WMIC/cmd forks. | Windows · Isolated FFI modules |
| [`crates/s2-adapter-linux`](crates/s2-adapter-linux) | Native Linux adapter reading `/proc` and `/sys`, passive `systemd`/`OpenRC`, PipeWire/PulseAudio (`pactl subscribe`), Wayland (`grim`/`hyprctl`/`wlr-randr`) & X11 (`xrandr`/`import`/`ffmpeg`) with graceful headless TTY degradation and pure-Rust PNG fallback. | `#![forbid(unsafe_code)]` · Linux |
| [`crates/s2-fleet`](crates/s2-fleet) | LAN mDNS (`_s2._tcp.local.`) discovery/advertising, peer execution client, and zero-dependency HTTP/JSON Koi Mesh bridge (Certmesh trust provenance, portless HTTPS offers, readiness reporting). | `#![forbid(unsafe_code)]` · Platform-agnostic |
| [`crates/s2-web`](crates/s2-web) | Axum HTTP/1.1 router, Sylin Night-Garden Web Console (`Cards · Live · Workbench · Connect · Ask · Settings · About`), JSON discovery manifest, REST/WireQuery/Policy/Codec endpoints, Streamable HTTP MCP (`POST /mcp`), and SSE / `multipart/x-mixed-replace` / binary wire streaming. | `#![forbid(unsafe_code)]` · Platform-agnostic |
| [`crates/s2-cli`](crates/s2-cli) | Single-binary `s2` entrypoint (`s2 launch`, `s2 serve`, `s2 mcp`): plain-text, `--json`/`--compact`, and binary `as cbor|protobuf|proto` renderers, NDJSON/multipart `watch` runner, and 2-tool stdio JSON-RPC 2.0 MCP server. | `#![forbid(unsafe_code)]` · Windows & Linux |

### The Four Canonical Archetypes

All 9 active domains (`this`, `doctor`, `memory`, `storage`, `devices`, `services`, `processes`, `sockets`, `metrics`) normalize into four structural archetypes inside `s2-spec`:

| Archetype | Structural Invariant | Domains |
| :--- | :--- | :--- |
| **1. Pool & Claims** | Physical capacity (`total_mb`, `used_mb`, `available_mb`) + synthetic `usage_ratio` & `pressure` bands preventing double-counting across DRAM, commit, discrete VRAM, and shared GPU apertures. | `memory`, `storage` |
| **2. Topology & Bindings** | Physical/bus graph (`parent_id`, `port.connector`, `bus.family`, `bus.bottlenecked`), decoded driver `binding` (`bound \| degraded \| unbound`), `exposure` reachability, and cross-domain `exports`. | `devices`, `sockets` |
| **3. Lifecycle Entities** | Named state machines (`id`, `status`, `start_mode`, `autostart`, `crashed`, `category`, `dependents_running`) with uniform verbs (`start`, `stop`, `restart`, `enable`, `disable`) and `--dry-run` blast-radius receipts. | `services`, `processes` |
| **4. Signals & Streams** | Single-turn normalized saturation ratios (`0.0..=1.0`) and `pressure` levels without two-turn raw counter delta math. | `metrics` |

### Powered by `LinqR`

S² uses the sibling [`LinqR`](../LinqR) workspace as its unified query, policy, and reactive spine:
- **`#[derive(Queryable)]`** generates compile-time field schemas that power `s2 describe`, zero-quote literal coercion, and self-correcting enum diagnostics with zero schema drift.
- **`linqr-wire` (`WireQuery`)** provides the canonical JSON AST shared by Shell-Native LINQ lowering, `POST /api/query/{domain}`, `POST /api/exec`, and `s2 mcp`.
- **`linqr-codec` (`HotCodecCache`)** boots once per process ([`crates/s2-engine/src/codec.rs`](crates/s2-engine/src/codec.rs)) to parse all **17 S² entities + 13 host clauses** (`as`, `every`, `within`, `width=`, `mode=`, `compression=`, `bins=`, `channels=`, `layout=`, `having`, `details`, `changes_only`, `dry_run`), cache compiled plans by `(entity, query, policy_epoch)`, and encode zero-`protoc` **CBOR**, **CBOR-Seq**, **Protobuf v3**, and live **`.proto3` schemas** directly from LinqR `Schema`s (`GET /api/describe/codec` & `GET /api/describe/proto/{entity}`).
- **`#[rules]` + `#[must(...)]`** compiles domain health invariants (`MEM_POOL_HEADROOM`, `STORAGE_VOLUME_HEADROOM`, `DEVICE_DRIVER_HEALTHY`, `DEVICE_LINK_FULL_SPEED`, `SERVICE_NOT_CRASHED`, `SENSITIVE_PORT_EXPOSURE`) directly into `s2 doctor`.
- **`linqr-stream`** underpins reactive watch diffs across CLI NDJSON and Web SSE streams.

---

## Blind Zero-Shot Agent Proof & Multi-Vendor Benchmarks

To validate S²'s zero-hallucination design under real agent constraints, S² has been evaluated across **two empirical benchmark suites** in isolated empty working directories:

1. **[S²-Bench #2 — 4-Vendor OS Diagnosis & Safe Remediation (`bench/REMEDIATION_RESULTS.md`)](bench/REMEDIATION_RESULTS.md)** *(77 runs across Anthropic Claude `haiku`/`sonnet`/`opus`, OpenAI Codex `gpt-6.3-astra`, Zhipu `glm-5.3-flash`, and local 24 GB GPU `qwen3:4b`/`14b`/`30b-a3b`)*:
   - **5.3× faster & 51% cheaper on Claude Sonnet (`high`):** `288.5s` (`$0.42`, 17 calls) in Cold Native Shell → **`54.8s` (`$0.20`, 6–8 calls)** on both `s2 ask` and `s2 doctor`, with **73% fewer output tokens**.
   - **Zero discovery tax:** With directional `s2 ask` + universal `next:` affordances, `sonnet (high)` (`54.84s` vs `54.86s`), `sonnet (low)` (`31.25s` vs `27.84s`), and `opus (low)` (`39.58s` vs `36.29s`) hit `3/3` exact evidence without ever being told `doctor` exists.
   - **Small local models beat Frontier Cold Shell by 20–31×:** A **2.5 GB local `qwen3:4b-instruct`** on an AMD RX 7900 XTX (`$0.00`) jumped from `1/3` in Cold Shell to **`3/3` exact evidence in `9.3s`** (`s2 doctor`) and **`13.8s`** (`s2 ask` alone) — **31× faster** than Claude Sonnet (`high`) Cold Shell.
   - **Safer remediation:** **100%** of frontier `s2 doctor` runs proactively verified zero transitive blast radius with `--dry-run` before recommending service fixes (`0%` in Cold Shell).
   - Full dataset & command traces: [bench/REMEDIATION_RAW_DATA.md](bench/REMEDIATION_RAW_DATA.md) · [bench/data/remediation_bench_raw.json](bench/data/remediation_bench_raw.json).

2. **[3-Arm Host Capability Benchmark (`bench/RESULTS.md`)](bench/RESULTS.md) & Blind Zero-Shot Audit:**
   - **CLI Introspection & Triage:** Used `s2 --help` → `s2 describe` → `s2 this` / `s2 doctor` to pinpoint exact degraded Bluetooth drivers (`CM_PROB_FAILED_ADD`), 2.5GbE link bottlenecks, and crashed autostart services in **4 calls / ~28s** vs. **16 calls / ~3m50s** in Cold Native Shell.
   - **Web API & SSE Consumption:** Discovered the full REST and SSE surface directly from `GET /`, queried filtered domains via `GET /api/this/{domain}?q=...` and `POST /api/exec`, and consumed live `GET /api/watch/{domain}` streams with **100% accuracy**.
   - **Deep Operational Safety Audits:** Traced cross-domain hardware-to-driver bindings (`devices` → `driver_service` → `services`), separated direct SCM `having dependencies` from transitive `blast_radius`, and executed safe `--dry-run` service lifecycle plans with **100% accuracy** and zero destructive side effects.

---

## Quick Start

```bash
# Install `s2` onto your PATH (~/.s2/bin) — builds release binary and adds PATH automatically
# Windows (PowerShell):
.\scripts\install.ps1
# Linux / macOS:
./scripts/install.sh

# Start S² (or reuse an already-running daemon) and pop open the Web Console from anywhere
s2 launch

# 1-turn triage, compiled policy audit, cold discovery, and live .proto3 synthesis
s2 this
s2 doctor
s2 describe
s2 describe processes as proto
s2 ask "how much gpu vram is free"

# Tier-0 controls, screen capture, and live OS push events
s2 get screen.preview --out preview.png
s2 watch events where category=audio.device

# Or run the Web Console + REST/SSE/Multipart API + Streamable HTTP MCP (`POST /mcp`) in the foreground
# (auto-publishes https://s2.<machine>.<suffix> when local Koi is running; pass --no-koi to opt out)
s2 serve --port 7722

# Full-stack horizontal (Koi) + vertical (S²) trace & verified LAN fleet cards
s2 explain s2
s2 lan cards where trust=verified

# Or attach any MCP client over stdio (2 tools: s2_discover, s2_exec)
s2 mcp
```

> **Implied Local Scope:** Local host scope (`this`) is implied whenever omitted — `s2 services ...` and `s2 this services ...` are equivalent, while bare `s2 this` returns the single-turn host triage rollup (use explicit `lan ...` / `lan/<host> ...` / `lan/all ...` for LAN fleet queries).

## Documentation

- **[Engineering epic — Trustworthy observations and fleet workload recommendations](docs/epics/trustworthy-fleet-queries.md)** — Planned S², Koi and LinqR integration work, acceptance criteria and implementation status.
- **[5-Minute Quickstart (`docs/QUICKSTART.md`)](docs/QUICKSTART.md)** — Build, first 60 seconds, zero-quote LINQ queries, dry-run service planning, live NDJSON streams, Web Console, Koi `explain`/trust filtering, and stdio + HTTP MCP setup.
- **[Hot Query Codec & Binary Wire Outputs (`docs/CODEC.md`)](docs/CODEC.md)** — How to build your own load-once `linqr-codec` dialect, zero-`protoc` CBOR / Protobuf v3 / `.proto3` synthesis, hardware-first display compression ladder, and zero-JS `multipart/x-mixed-replace` streaming.
- **[Practical Recipes & How-To Guide (`docs/HOWTO.md`)](docs/HOWTO.md)** — Real-world recipes for hardware bottleneck triage, service safety audits, zero-polling status bars, HTTP/`WireQuery` automation, MCP integration, S² × Koi Mesh HTTPS & `explain`, and embedding S² as a Rust `sysinfo` library.
- **[Multi-Vendor Remediation Benchmark (`bench/REMEDIATION_RESULTS.md`)](bench/REMEDIATION_RESULTS.md)** — 77-run evaluation across Claude, Codex, GLM, and local 24 GB GPU models + [raw dataset (`bench/REMEDIATION_RAW_DATA.md`)](bench/REMEDIATION_RAW_DATA.md).
- **[Per-OS Adapter Lessons & Agent Collaboration Playbook (`docs/adapters/ADAPTER_PLAYBOOK.md`)](docs/adapters/ADAPTER_PLAYBOOK.md)** — Agent-driven workflow (plus root [`AGENTS.md`](AGENTS.md)) to audit S² on any distro, compositor, or OS, contribute sub-adapters with golden-fixture tests, and record hardware quirks in the [Adapter Lessons Ledger](docs/adapters/README.md).
- **[Architecture & Product RFC (`s2_semantic_substrate_rfc.md`)](s2_semantic_substrate_rfc.md)** — Design principles, red-team audit, and roadmap.
