# S² 5-Minute Quickstart

Go from source checkout to live host triage, zero-quote queries, safe dry-run service planning, reactive NDJSON streams, Web Console, and MCP in five minutes.

---

## Prerequisites & Build

- **Rust:** `1.89+` (Edition 2024)
- **OS:** Windows (`s2-adapter-windows`) or Linux (`s2-adapter-linux`)
- **Workspace Layout:** Ensure the sibling `../LinqR` workspace is checked out alongside `s2` (referenced by path in `Cargo.toml`).

```bash
# Install `s2` into ~/.s2/bin and add it to your persistent PATH (builds release binary automatically)
# Windows (PowerShell):
.\scripts\install.ps1
# Linux / macOS:
./scripts/install.sh

# Launch S² from anywhere — starts the daemon (or reuses an existing one) and opens the Web Console
s2 launch
```

*(Prefer building without installing? Run `cargo build --release` and invoke `./target/release/s2` or `.\target\release\s2.exe`, and run `cargo test --workspace` to verify all tests.)*

---

## Minute 1: Your First 60 Seconds

Start with **live host triage** and **cold zero-I/O discovery**:

```bash
# 1. Single-turn host triage card (OS, CPU, DRAM, GPU VRAM, storage, services, sockets, top anomalies)
s2 this

# 2. Full compiled LinqR #[rules] anomaly & bottleneck audit across all domains
s2 doctor

# 3. Cold zero-I/O overview of every domain, archetype, capability, and mutation verb
s2 describe

# 4. Exact typed schema, enum variants, synthetic fields, sub-collections, and examples for a domain
s2 describe devices

# 5. Cold natural-language intent resolver (maps goals to exact CLI + Web commands)
s2 ask "how much gpu vram is free"
```

Example output from `s2 ask "how much gpu vram is free"`:

```text
ASK: "how much gpu vram is free" (target: this, cold/inert: true)

#1 [1.00] memory | auth: ok
  intent : Query dedicated GPU VRAM capacity and available video memory
  cli    : s2 memory where medium=vram
  web    : GET /api/this/memory?q=where%20medium=vram
  schema : s2 describe memory
```

> **Cold Discovery Guarantee:** `s2 --help`, `s2 describe`, `s2 describe <domain>`, and `s2 ask "..."` read compiled-in schema metadata and passive host capabilities with **zero hardware polling or device wakeup**.

> **Implied Local Scope:** Local host scope (`this`) is implied whenever omitted — `s2 services ...` and `s2 this services ...` are equivalent, while bare `s2 this` returns the single-turn host triage rollup (use explicit `lan ...` / `lan/<host> ...` / `lan/all ...` for LAN peers).

---

## Minute 2: Shell-Native LINQ Without Quotes

S²'s query grammar uses word operators (`eq`/`=`, `ne`, `gt`, `ge`, `lt`, `le`, `in`, `contains`, `startswith`, `endswith`, `ieq`, `isnull`, `isnotnull`, `and`, `or`, `not`) and bare booleans — **no quotes, pipes, `$`, `>`, or `{}` required**. Every command below executes identically in `bash`, `zsh`, `fish`, `pwsh` 7, Windows `powershell.exe` 5.1, and `cmd.exe`:

```bash
# Filter with `where` and bare boolean truthiness
s2 devices where bus.bottlenecked
s2 devices where binding=degraded or bus.bottlenecked

# Sort, slice, and project specific columns
s2 processes orderby working_set_mb desc take 5 select id,name,working_set_mb,threads

# Scope sub-collections with `having` (`exports` on devices, `dependencies` on services, `pools` on memory)
s2 memory having pools where medium=vram and available_mb ge 4096
s2 devices having exports where domain=storage select id,parent_id,name,export_target

# Fast scalar aggregates (`count` or `exists`)
s2 services where status=up count
s2 devices where bus.bottlenecked exists

# Concurrent scatter-gather read in one invocation (`also`)
s2 memory also storage also metrics

# Sequential causal batch (`then`)
s2 memory where medium=vram then sockets where exposure=wildcard take 5
```

### Deterministic JSON Output

Pass `--json` (pretty JSON) or `--json --compact` (single-line JSON) anywhere in the command:

```bash
s2 doctor --json
s2 memory where medium=vram --json --compact
```

If you ever pass an invalid field or enum value (e.g. `status=running`), S² returns a 1-turn self-correcting error listing the exact valid enum variants (`up | down | starting | stopping | paused`) and schema command.

---

## Minute 3: Safe Dry-Run Service Planning & Blast Radius

S² supports five lifecycle verbs on `services`: `start`, `stop`, `restart`, `enable`, and `disable`. Always preview with `--dry-run` first — it mutates nothing and returns a structured `MutationReceipt` with elevation requirements, transitive running-dependent blast radius, and native OS commands:

```bash
# Inspect the transitive blast radius of stopping a core OS service
s2 service RpcSs stop --dry-run

# Preview disabling a service without changing system config
s2 service Spooler disable --dry-run
```

Example dry-run receipt:

```text
MUTATION RECEIPT: services/Spooler disable [DRY-RUN]
  outcome       : planned_dry_run (converged: false)
  transition    : auto -> auto (expected: disabled)
  backend       : windows/win32-scm | elevation_required: true | elapsed: 0ms
  message       : Dry-run plan: would invoke Win32 SCM `disable` on `Spooler` (requires administrator elevation)
  native_action : sc.exe config Spooler start= disabled
  inspect       : sc.exe qc Spooler
```

---

## Minute 4: Live Streams, OS Push Events, 60 Hz Capture & Binary Wire Outputs (`watch`, `get`, `as`)

Stream live structural deltas, unified OS push events, real-time audio FFT spectrums, or hardware-accelerated 60 Hz screen frames — and encode any query directly to CBOR or Protobuf v3 with zero `protoc`:

```bash
# Emit only live process changes (skip initial snapshot), sampling every 250ms, stop after 5 change events
s2 watch processes --changes-only every 250ms take 5

# Watch a single service for up to 10 seconds
s2 watch service Spooler within 10s

# Project only the fields your widget needs
s2 watch processes --changes-only every 500ms take 5 select id,name,working_set_mb

# Unified 0%-polling OS push event bus (Bluetooth/USB audio hot-plug, theme switches, display changes)
s2 watch events where category=audio.device and (event=connect or event=disconnect)

# Still screen thumbnail (`width=320`) & per-monitor portrait capture (`compression=lossy`)
s2 get screen.preview --out preview.png
s2 get screen.capture/mon-2 width=256 compression=lossy --out portrait.jpg

# 60 Hz hardware-accelerated zero-Base64 live screen stream (DXGI + GPU VideoProcessorBlt on Windows)
s2 watch screen.capture width=256 compression=lossy every 60hz as multipart/x-mixed-replace

# Demand-activated 512-pt pure-Rust audio FFT spectrum (0% idle CPU, self-healing on device disconnect)
s2 watch audio.spectrum bins=16 layout=stereo every 60hz

# Zero-`protoc` binary Protobuf v3 / CBOR outputs & live `.proto3` schema synthesis
s2 processes orderby working_set_mb desc take 5 as protobuf --out procs.pb
s2 describe processes as proto
s2 describe events as proto
```

Each NDJSON `watch` line is a self-contained JSON event (`snapshot`, `added`, `changed`, `removed`, or `heartbeat`):

```json
{"seq":1,"timestamp_ms":1797789794864,"domain":"processes","event":"changed","key":"5924","changed_fields":["private_mb","working_set_mb"],"row":{"exe_path":"","id":5924,"memory_share":0.0004,"name":"svchost.exe","parent_pid":1856,"private_mb":11,"status":"running","threads":17,"working_set_mb":24}}
```

*(Note: Without `--changes-only` / `--no-initial`, initial matching `snapshot` rows are emitted first and count toward `take`.)*

---

## Minute 5: Web Console (`s2 launch`), Policy Control Plane, REST/SSE & MCP

### Start the Web Ingest Plane

```bash
# Launch (or reuse) S² and open the Web Console directly in your browser
s2 launch

# Or run in the foreground on a specific port / address
s2 serve --port 7722
# s2 serve --bind 127.0.0.1:7722
# Disable opportunistic local Koi integration (or set S2_NO_KOI=1):
# s2 serve --port 7722 --no-koi
```

- **In a browser:** Open `http://127.0.0.1:7722/` (`Accept: text/html`) — or `https://s2.<machine>.<suffix>` when local Koi is running (`http://127.0.0.1:5641`, override via `S2_KOI_URL`) — to explore the **Sylin Night-Garden Web Console** (`Cards · Live · Workbench · Connect · Ask · Settings · About`):
  - **`#live` 5-Panel Multi-Stream Showcase:** Streams **Audio Output**, **Audio Input / Mic**, **Host Metrics**, **Live OS Events** (unified `/api/watch/system.events` with live audio/monitor dropdown auto-refresh), and GPU-composited `<canvas>` (`createImageBitmap`) **Screen Preview** up to **60 Hz** simultaneously.
  - **`Settings → Policy`:** Tune the persistent 4-ring exposure matrix (`off < local < mesh < lan` × `read | stream | write | run`, saved to `~/.s2/policy.json`) — e.g. widen `system.display.capture` from `local` to `mesh` for remote Koi HTTPS peers.
  - **`Settings → Daemon & safety`:** Inspect the live `linqr-codec` grammar manifest (`17 entities · 13 clauses`), prepared-plan cache hit rate, and detected hardware display encoders (`/api/describe/codec`).
- **From `curl` or an agent:** `curl http://127.0.0.1:7722/` returns the self-describing JSON discovery manifest listing every domain, grammar rule, and REST/SSE/Multipart/MCP endpoint:

```bash
curl -s http://127.0.0.1:7722/
curl -s http://127.0.0.1:7722/api/this
curl -s http://127.0.0.1:7722/api/explain/s2
curl -s http://127.0.0.1:7722/api/describe/codec
curl -s http://127.0.0.1:7722/api/describe/proto/events
curl -s http://127.0.0.1:7722/api/policy
curl -s "http://127.0.0.1:7722/api/this/devices?q=where%20bus.bottlenecked"
curl -s -N "http://127.0.0.1:7722/api/watch/processes?changes_only=true&every=250ms&take=3"
```

### Horizontal (Koi) × Vertical (S²) Triage & Trust Filtering

When Koi is present (zero Cargo dependency; works 100% standalone without it), `s2` enriches fleet cards with signed Certmesh provenance and joins horizontal Koi routes with vertical OS telemetry:

```bash
# Filter LAN fleet cards to Certmesh-verified machines (vs ambient unverified mDNS)
s2 lan cards where trust=verified

# Full-stack causal trace: [HORIZONTAL · KOI] routes/offers/readiness + [VERTICAL · S²] sockets/processes/services/doctor
s2 explain s2
s2 explain 7722
```

### Connect an MCP Client (Stdio or Streamable HTTP, 2 Tools, `<250` Tokens)

```bash
# Local stdio JSON-RPC 2.0 transport
s2 mcp
```

Or call the exact same 2-tool JSON-RPC 2.0 MCP surface over **Streamable HTTP (`POST /mcp`)** exposed by `s2 serve` (and over Koi Mesh HTTPS at `https://s2.<machine>.internal/mcp`, respecting `--read-only`):

```bash
curl -s -X POST http://127.0.0.1:7722/mcp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

Both `s2 mcp` and `POST /mcp` expose strictly two tools:
1. **`s2_discover`** — cold zero-I/O `help`, `describe` (overview or single domain), and `ask`.
2. **`s2_exec`** — executes any Shell-Native LINQ `cmd` string or structured `domain` + `wire_query` / `point_key` lookup.

---

## Next Steps

Ready for production recipes? Head to **[docs/HOWTO.md](HOWTO.md)** for hardware bottleneck triage, service safety audits, Tier-0 OS controls & MIME-agnostic clipboard, 60 Hz screen capture & audio FFT streaming, unified OS push events, 4-ring exposure policies, HTTP/`WireQuery` JSON AST examples, MCP client config snippets, and embedding S² as a Rust `sysinfo` crate — or dive into **[docs/CODEC.md](CODEC.md)** for the `linqr-codec` bootloader and zero-`protoc` binary wire formats.
