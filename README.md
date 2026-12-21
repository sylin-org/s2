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
| **Web / HTTP / SSE** | `s2 serve --port 7722` | Content-negotiated `GET /` serves an interactive dark-mode HTML Console for browsers (`Accept: text/html`) and a self-describing JSON discovery manifest for `curl` & agents. Exposes REST (`/api/this`, `/api/this/doctor`, `/api/explain/{target}`, `/api/koi`, `/api/describe/{domain}`, `/api/ask`, `/api/this/{domain}?q=...`), `POST /api/exec` (Shell-Native LINQ **or** `linqr-wire` JSON AST), `POST /api/query/{domain}`, Streamable HTTP MCP (`POST /mcp`), and live SSE `GET /api/watch/{domain}` with typed delta events and clean `event: done` termination. |
| **MCP (stdio & HTTP)** | `s2 mcp` / `POST /mcp` | JSON-RPC 2.0 server over local stdio (`s2 mcp`) **or** Streamable HTTP (`POST /mcp` on `s2 serve` and Koi Mesh HTTPS `https://s2.<machine>.internal/mcp`, respecting `--read-only`) exposing strictly **two tools** (`s2_discover` and `s2_exec`) in **`<250` tokens** (`<1,400` bytes total schema). |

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

S² is organized as a clean 6-crate Rust 2024 workspace where `#![forbid(unsafe_code)]` is enforced everywhere outside isolated Win32 FFI modules in `s2-adapter-windows`:

| Crate | Role | Safety & Platform Notes |
| :--- | :--- | :--- |
| [`crates/s2-spec`](crates/s2-spec) | Canonical 4-archetype domain models, Stage-2 pure synthesis (`from_atom`), compiled `#[rules]` policies, `DomainDescriptor` schemas, and `MutationReceipt` / `S2StreamEvent` contracts. | `#![forbid(unsafe_code)]` · Platform-agnostic |
| [`crates/s2-engine`](crates/s2-engine) | `PlatformAdapter` trait, Shell-Native LINQ lexer/parser, `then`/`also` batch executor, `LinqR` / `linqr-wire` query & `having` execution, cold `ask` intent resolver, `doctor` evaluator, and reactive `watch` stream engine. | `#![forbid(unsafe_code)]` · Platform-agnostic |
| [`crates/s2-adapter-windows`](crates/s2-adapter-windows) | Native Windows adapter using direct Win32, DXGI 1.4, SetupAPI/CfgMgr32, IP Helper, Toolhelp32, and SCM (`NotifyServiceStatusChangeW`) APIs via `windows-rs`. Zero PowerShell/WMIC/cmd forks. | Windows · Isolated FFI modules |
| [`crates/s2-adapter-linux`](crates/s2-adapter-linux) | Native Linux adapter reading `/proc` and `/sys` (PCI/USB/DRM/net/block) with passive `systemd` and `OpenRC` detection and lifecycle support. | `#![forbid(unsafe_code)]` · Linux |
| [`crates/s2-web`](crates/s2-web) | Axum HTTP/1.1 router, content-negotiated dark-mode HTML Console + JSON discovery manifest, REST/WireQuery endpoints, and SSE `/api/watch/{domain}` adapter. | `#![forbid(unsafe_code)]` · Platform-agnostic |
| [`crates/s2-cli`](crates/s2-cli) | Single-binary `s2` entrypoint: plain-text & `--json`/`--compact` renderers, NDJSON `watch` runner, `s2 serve` launcher, and 2-tool `s2 mcp` stdio JSON-RPC 2.0 server. | `#![forbid(unsafe_code)]` · Windows & Linux |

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
- **`linqr-codec` (`HotCodecCache`)** boots once per process ([`crates/s2-engine/src/codec.rs`](crates/s2-engine/src/codec.rs)) to parse all 16 S² entities + 13 host clauses (`as`, `every`, `within`, `compression=`, `having`), cache compiled queries by `policy_epoch`, and encode zero-`protoc` **CBOR**, **CBOR-Seq**, **Protobuf v3**, and live **`.proto3` schemas** directly from LinqR `Schema`s.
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

# 1-turn triage, compiled policy audit, and cold zero-I/O discovery
s2 this
s2 doctor
s2 describe
s2 ask "how much gpu vram is free"

# Or run the Web Console + REST/SSE API + Streamable HTTP MCP (`POST /mcp`) in the foreground
# (auto-publishes https://s2.<machine>.<suffix> when local Koi is running; pass --no-koi to opt out)
s2 serve --port 7722

# Full-stack horizontal (Koi) + vertical (S²) trace & verified LAN fleet cards
s2 explain s2
./target/release/s2 lan cards where trust=verified

# Or attach any MCP client over stdio (2 tools: s2_discover, s2_exec)
./target/release/s2 mcp
```

> **Implied Local Scope:** Local host scope (`this`) is implied whenever omitted — `s2 services ...` and `s2 this services ...` are equivalent, while bare `s2 this` returns the single-turn host triage rollup (use explicit `lan ...` / `lan/<host> ...` / `lan/all ...` for LAN fleet queries).

## Documentation

- **[5-Minute Quickstart (`docs/QUICKSTART.md`)](docs/QUICKSTART.md)** — Build, first 60 seconds, zero-quote LINQ queries, dry-run service planning, live NDJSON streams, Web Console, Koi `explain`/trust filtering, and stdio + HTTP MCP setup.
- **[Hot Query Codec & Binary Wire Outputs (`docs/CODEC.md`)](docs/CODEC.md)** — How to build your own load-once `linqr-codec` dialect, zero-`protoc` CBOR / Protobuf v3 / `.proto3` synthesis, hardware-first display compression ladder, and zero-JS `multipart/x-mixed-replace` streaming.
- **[Practical Recipes & How-To Guide (`docs/HOWTO.md`)](docs/HOWTO.md)** — Real-world recipes for hardware bottleneck triage, service safety audits, zero-polling status bars, HTTP/`WireQuery` automation, MCP integration, S² × Koi Mesh HTTPS & `explain`, and embedding S² as a Rust `sysinfo` library.
- **[Multi-Vendor Remediation Benchmark (`bench/REMEDIATION_RESULTS.md`)](bench/REMEDIATION_RESULTS.md)** — 77-run evaluation across Claude, Codex, GLM, and local 24 GB GPU models + [raw dataset (`bench/REMEDIATION_RAW_DATA.md`)](bench/REMEDIATION_RAW_DATA.md).
- **[Architecture & Product RFC (`s2_semantic_substrate_rfc.md`)](s2_semantic_substrate_rfc.md)** — Design principles, red-team audit, and roadmap.
