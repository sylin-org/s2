# S² Practical Recipes & How-To Guide

Task-oriented recipes for human operators, desktop status bars, shell scripts, HTTP/SSE automation, AI agents, and Rust library consumers.

Every CLI command below is **zero-quote Shell-Native LINQ** and runs identically in `bash`, `zsh`, `fish`, `pwsh` 7, Windows `powershell.exe` 5.1, and `cmd.exe`.

---

## 1. Hardware & Bottleneck Triage

### Inspect GPU PCIe Link Physics, VRAM, and Driver Binding

```bash
# GPU hardware adapter details (PCIe Gen/lanes, VRAM, backing driver service & version)
s2 devices where class=gpu select id,name,vendor,link_detail,vram_mb,driver_service,driver_version

# Live dedicated GPU VRAM vs. shared GPU aperture vs. DRAM & commit pools
s2 memory
s2 memory where medium=vram

# Check for >= 8 GiB free discrete VRAM (great for local LLM placement scripts)
s2 memory having pools where medium=vram and available_mb ge 8192
```

### Catch USB 2.0 / 3.0 Cable Downgrades & NIC Link Bottlenecks

Stage-2 synthesis computes `bus.bottlenecked = true` whenever negotiated `bus.speed_mbps < bus.max_mbps`, and classifies physical geometry via `port.connector` (`pcie | m2_nvme | usb_c | usb_a | sata | display_out | wireless | internal | virtual_port | unknown`):

```bash
# All bottlenecked physical links (e.g. 2.5GbE NIC at 1000 Mbps, USB 3.0 dock/adapter on USB 2.0 480 Mbps)
s2 devices where bus.bottlenecked select id,name,class,port.connector,bus.speed_mbps,bus.max_mbps,link_detail

# Filter specifically for bottlenecked USB-C or USB-A links
s2 devices where port.connector=usb_c and bus.bottlenecked
s2 devices where port.connector=usb_a and bus.bottlenecked

# Audit both degraded drivers (non-zero Win32 CM_PROB_*) AND link bottlenecks in one shot
s2 devices where binding=degraded or bus.bottlenecked select id,name,binding,problem_code,problem_reason,link_detail
```

### Trace Disk → Storage Volume Exports & Hardware Parent Trees

```bash
# Find physical storage devices exporting mounted volumes (`storage/c`, `storage/e`, etc.)
s2 devices having exports where domain=storage select id,name,parent_id,link_detail,export_target

# Correlate with volume filesystem, bus transport, headroom, and NTFS VSS capability
s2 storage select id,mount,label,filesystem,bus,available_mb,total_mb,pressure,vss_capable

# Inspect the full untruncated vertical card for a single device (including parent_id & native_instance_id)
s2 device disk-2

# Walk up to its parent controller node using parent_id (e.g. disk-7)
s2 device disk-7
```

### Cross-Domain Kernel Driver Lookup (`devices` → `driver_service` → `services`)

Every hardware device exposes its backing kernel or userland service in `driver_service`. Look it up in `O(1)` inside `services`:

```bash
# Step 1: Identify the backing driver_service for storage controllers or GPUs
s2 devices where class=storage select id,name,parent_id,driver_service,driver_version

# Step 2: Inspect the kernel driver record directly in `services`
s2 service stornvme
```

`s2 service stornvme` returns the full `kernel_driver` card (`category: hardware_driver`, `service_kind: kernel_driver`, `status: up`, `binary_path: \SystemRoot\System32\drivers\stornvme.sys`).

---

## 2. Service Lifecycle & Safety Audits

### O(1) Point Lookup & Semantic Categories

S² classifies every service into a normalized `category`:
`network | security | storage | graphics_audio | desktop_shell | virtualization_containers | telemetry_update | hardware_driver | core_os | application`.

```bash
# O(1) point lookup — prints all 23 fields untruncated
s2 service EventLog

# Inspect running services in a specific semantic category
s2 services where category=security and status=up select id,display_name,start_mode,account
s2 services where category=virtualization_containers select id,status,start_mode,working_set_mb

# Find crashed autostart services (autostart=true, status=down, non-zero non-1077 exit_code)
s2 services where crashed select id,display_name,exit_code,exit_code_meaning
```

### Audit Wildcard-Exposed Services by Memory Footprint

```bash
# Services listening on wildcard interfaces (0.0.0.0 / ::), ranked by resident working-set memory
s2 services where exposure=wildcard orderby working_set_mb desc select id,working_set_mb,listening_ports,exposure,account

# Cross-check exact listening ports and owning processes in `sockets`
s2 sockets where exposure=wildcard orderby port asc select protocol,local_addr,port,pid,process_name
```

### Direct Dependencies vs. Transitive Blast Radius

Understand the difference between **direct 1-hop dependencies** (`having dependencies`) and the **full transitive running blast radius** (`--dry-run`):

```bash
# Direct 1-hop services that list RpcSs in their dependency edges
s2 services having dependencies where target_id=RpcSs select id,status,category

# Count direct dependents
s2 services having dependencies where target_id=RpcSs count

# Transitive blast radius: computes EVERY running service impacted if RpcSs stops
s2 service RpcSs stop --dry-run
```

### Safe Dry-Run Planning (`start`, `stop`, `restart`, `enable`, `disable`)

```bash
# Preview startup config changes without modifying SCM / systemd / OpenRC
s2 service Spooler disable --dry-run
s2 service Spooler enable --dry-run

# Preview a restart with backend, privilege check, and native command
s2 service Spooler restart --dry-run
```

### Mutate-Then-Watch Convergence

Combine a lifecycle verb with `then watch ... within <dur>` to verify post-condition convergence in a single sequential batch:

```bash
# Dry-run plan followed by a bounded convergence watch
s2 service Spooler restart --dry-run then watch service Spooler within 5s

# Live restart + race-free post-condition convergence (requires elevated privileges)
s2 service Spooler restart then watch service Spooler where status=up within 10s
```

---

## 3. Zero-Polling Status Bars & Automation

### CLI NDJSON Streams for Desktop Bars & Scripts (`Waybar`, `Quickshell`, `Yasb`, `Zebar`, `jq`)

Use `--changes-only` (alias `--no-initial`) to suppress the initial full dump and emit only real field deltas, and `select` to keep payloads minimal:

```bash
# Stream only process memory/thread changes as 1-line NDJSON
s2 watch processes --changes-only every 500ms select id,name,working_set_mb,threads

# Watch memory pool pressure changes every 2s (ideal for a RAM/VRAM bar widget)
s2 watch memory --changes-only every 2s select id,medium,available_mb,usage_ratio,pressure

# Event-driven service watch (uses native Win32 NotifyServiceStatusChangeW on Windows)
s2 watch services --changes-only select id,status,pid,exit_code

# Pipe directly into jq for custom bar formatting
s2 watch metrics --changes-only every 1s select id,utilization_ratio,pressure | jq -r '"\(.row.id): \(.row.utilization_ratio * 100 | round)% (\(.row.pressure))"'
```

### Web SSE Streams (`/api/watch/{domain}`)

Start `s2 serve --port 7722` and subscribe over standard Server-Sent Events (`text/event-stream`):

```bash
# Stream 5 process delta events (changes_only=true skips initial snapshot), then exit cleanly on `event: done`
curl -s -N "http://127.0.0.1:7722/api/watch/processes?changes_only=true&every=250ms&take=5&select=id,name,working_set_mb"

# Watch a single service for 15 seconds with keep-alive heartbeats
curl -s -N "http://127.0.0.1:7722/api/watch/services?key=Spooler&within=15s"
```

SSE frame anatomy:
- `event:` is one of `snapshot`, `added`, `changed`, `removed`, `heartbeat`, `s2_error`, or terminal `done` (`data: {"reason":"complete"}`).
- `id:` carries the monotonic event sequence number (`ev.seq`).
- `data:` is the compact JSON `S2StreamEvent` (`seq`, `timestamp_ms`, `domain`, `event`, `key`, `changed_fields`, `row`).

---

## 4. Using `s2` via HTTP & `WireQuery` JSON AST

Start the HTTP adapter once:

```bash
s2 serve --port 7722
```

### Content-Negotiated Root & Cold Discovery

```bash
# Agents / scripts (default JSON discovery manifest)
curl -s http://127.0.0.1:7722/

# Interactive dark-mode HTML Console (open in browser or request text/html)
curl -s -H "Accept: text/html" http://127.0.0.1:7722/ | head -n 5

# Cold zero-I/O schema & natural-language intent endpoints
curl -s http://127.0.0.1:7722/api/describe
curl -s http://127.0.0.1:7722/api/describe/services
curl -s "http://127.0.0.1:7722/api/ask?q=gpu+vram"
curl -s -X POST http://127.0.0.1:7722/api/ask \
  -H "Content-Type: application/json" \
  -d '{"q":"bottlenecked usb devices"}'
```

### Triage, Doctor, Point Lookups & Query-String LINQ

```bash
# Host rollup & compiled LinqR doctor audit
curl -s http://127.0.0.1:7722/api/this
curl -s http://127.0.0.1:7722/api/this/doctor

# Single-string ?q=<shell-native-linq>
curl -s "http://127.0.0.1:7722/api/this/services?q=where%20status=up%20take%205%20select%20id,category"

# Structured query parameters (?where=&having=&orderby=&skip=&take=&select=&count=&exists=&details=)
curl -s "http://127.0.0.1:7722/api/this/processes?orderby=working_set_mb%20desc&take=5&select=id,name,working_set_mb"

# O(1) point lookup
curl -s http://127.0.0.1:7722/api/this/services/EventLog
```

### `POST /api/exec` (Shell-Native LINQ or `WireQuery` AST)

`POST /api/exec` accepts **either** a Shell-Native LINQ command string (`cmd`, including `then`/`also`/`--dry-run`) **or** a structured `domain` + `wire_query` payload:

```bash
# Execute a Shell-Native LINQ command (including dry-run plans or `also` batches)
curl -s -X POST http://127.0.0.1:7722/api/exec \
  -H "Content-Type: application/json" \
  -d '{"cmd":"service RpcSs stop --dry-run"}'

# Execute a structured linqr-wire WireQuery JSON AST via /api/exec
curl -s -X POST http://127.0.0.1:7722/api/exec \
  -H "Content-Type: application/json" \
  -d '{
    "domain": "services",
    "wire_query": {
      "filter": { "field": "status", "op": "eq", "value": "up" },
      "order_by": [{ "field": "working_set_mb", "dir": "desc" }],
      "take": 5,
      "select": ["id", "status", "working_set_mb", "category"]
    }
  }'
```

### `POST /api/query/{domain}` (Direct `WireQuery` AST)

Send a `linqr-wire` `WireQuery` JSON object directly to any domain:

```bash
curl -s -X POST http://127.0.0.1:7722/api/query/devices \
  -H "Content-Type: application/json" \
  -d '{
    "filter": { "field": "bus.bottlenecked", "op": "eq", "value": true },
    "select": ["id", "name", "port.connector", "link_detail"]
  }'
```

---

## 5. Wiring `s2 mcp` into AI Coding & Ops Agents

`s2 mcp` runs a stateless, zero-daemon JSON-RPC 2.0 MCP server over `stdin`/`stdout` exposing only **two tools** (`s2_discover` and `s2_exec`) in `<250` tokens total schema. *(For remote or network-attached MCP clients over HTTP or Koi Mesh HTTPS, see [Section 6: Streamable HTTP MCP (`POST /mcp`)](#connecting-remote-mcp-clients-via-streamable-http-post-mcp) below.)*

### MCP Client Configuration

Add S² to Claude Desktop, Cursor, Windsurf, or any MCP-compatible host config:

```json
{
  "mcpServers": {
    "s2": {
      "command": "s2",
      "args": ["mcp"]
    }
  }
}
```

*(On Windows without `s2.exe` on `PATH`, set `"command": "E:\\repo\\github\\sylin-org\\s2\\target\\release\\s2.exe"`.)*

### The 2-Tool Agent Workflow

1. **Cold orientation with `s2_discover`** (zero hardware I/O):
   - Overview: `{"mode": "describe"}`
   - Single-domain schema & valid enums: `{"mode": "describe", "domain": "devices"}`
   - Natural-language goal lookup: `{"mode": "ask", "intent": "gpu vram"}`
   - Micro-manual: `{"mode": "help"}`
2. **Execute queries, audits, or dry-run plans with `s2_exec`**:
   - Shell-Native LINQ: `{"cmd": "doctor"}` or `{"cmd": "service RpcSs stop --dry-run"}`
   - Structured `WireQuery`: `{"domain": "services", "wire_query": {"filter": {"field": "status", "op": "eq", "value": "up"}, "take": 10, "select": ["id", "category"]}}`
   - O(1) point lookup: `{"domain": "services", "point_key": "EventLog"}`

*(Streaming `watch` is intentionally rejected on synchronous MCP `tools/call` with a clean error pointing agents to CLI `s2 watch ...` or SSE `GET /api/watch/{domain}`.)*

### Local Stdio Smoke Test

Verify `s2 mcp` directly from a shell:

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"s2_discover","arguments":{"mode":"ask","intent":"gpu vram"}}}' \
  | s2 mcp
```

---

## 6. S² × Koi Mesh: Trusted HTTPS, Trust Filtering, `explain`, & Streamable HTTP MCP

S² integrates with a local Koi daemon strictly at runtime over HTTP/JSON (`/v1/*` at `http://127.0.0.1:5641`, zero Cargo dependency). If Koi is not installed or not running, S² works 100% standalone. Configure a custom endpoint with `S2_KOI_URL` or opt out explicitly with `S2_NO_KOI=1` or `s2 serve --no-koi`.

### Publish Portless Trusted HTTPS & Mesh Offers

```bash
# Opportunistically registers with local Koi when reachable
s2 serve --port 7722

# Opt out of Koi integration on a specific run
s2 serve --port 7722 --no-koi

# Safe read-only web + remote MCP mode (blocks mutating service verbs)
s2 serve --port 7722 --read-only
```

When local Koi is present, `s2 serve` automatically:
1. Publishes a portless trusted HTTPS route at `https://s2.<machine>.<suffix>` (e.g. `https://s2.leo-desktop-01.internal`).
2. Registers `s2-web` (`_http._tcp`) and `s2-mcp` (`_mcp._tcp`) offers in Koi's catalog.
3. Periodically reports `s2.doctor` readiness evidence and cleans up routes/offers gracefully on shutdown.

In the **Web Console** (backed by `GET /api/koi`):
- The top ribbon shows a `koi · <space>.<suffix>` status pill.
- **Cards** displays `VERIFIED`/`AMBIENT` badges, an `Open HTTPS` action, a collapsible list of Koi-verified machines without S², and `Horizontal routes on this metal` with 1-click `Explain`.
- **Workbench** includes `verified LAN` and `explain s2` presets plus an L-shaped horizontal + vertical trace renderer.
- **Connect** includes a **Koi Mesh & HTTP MCP** panel with ready-to-copy URLs.

### Filter Fleet Cards by Certmesh Trust Provenance

`s2 card` and `s2 lan cards` expose `trust` (`verified` against Koi's signed Certmesh roster vs `ambient` unverified mDNS) and `https_url`:

```bash
# Inspect this machine's card (including https_url and trust provenance)
s2 card

# List all discovered LAN peers
s2 lan cards

# Filter strictly to Certmesh-verified fleet members
s2 lan cards where trust=verified
```

### Full-Stack Horizontal + Vertical Causal Trace (`s2 explain`) & Combined Blast Radius

Trace any service name, route target, or listening port across both Koi's horizontal mesh (`[HORIZONTAL · KOI]` routing, catalog offers, and readiness) and S²'s vertical OS stack (`[VERTICAL · S²]` listening sockets, owning processes, services, and `doctor` anomalies) in one command:

```bash
# Trace the S² service/route or a specific listening port end-to-end
s2 explain s2
s2 explain 7722

# Equivalent REST endpoint
curl -s http://127.0.0.1:7722/api/explain/s2
curl -s http://127.0.0.1:7722/api/explain/7722

# Dry-run service mutations also enrich MutationReceipt.horizontal_routes with any Koi HTTPS routes riding on that host/port
s2 service Spooler stop --dry-run --json
```

### Connecting Remote MCP Clients via Streamable HTTP (`POST /mcp`)

In addition to stdio `s2 mcp`, `s2 serve` exposes the exact same 2-tool JSON-RPC 2.0 MCP surface (`s2_discover`, `s2_exec`) over **Streamable HTTP** at `POST /mcp` — locally at `http://127.0.0.1:7722/mcp` or over Koi Mesh HTTPS at `https://s2.<machine>.internal/mcp` (respecting `--read-only`):

```bash
# List the 2-tool schema over Streamable HTTP MCP
curl -s -X POST http://127.0.0.1:7722/mcp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'

# Execute an S² query over Koi Mesh HTTPS MCP
curl -s -X POST https://s2.leo-desktop-01.internal/mcp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"explain s2"}}}'
```

Point any Streamable HTTP MCP client at your machine's mesh endpoint:

```json
{
  "mcpServers": {
    "s2-mesh": {
      "url": "https://s2.leo-desktop-01.internal/mcp"
    }
  }
}
```

---

## 7. Embedding `s2-spec` + `s2-adapter-*` as a Next-Gen Rust `sysinfo` Library

Because S²'s CLI, Web, and MCP planes are thin layers over pure library crates, Rust applications (TUIs, game launchers, local AI runners checking true discrete VRAM, build orchestrators) can embed the adapters and `S2Engine` directly without spawning a subprocess.

### `Cargo.toml`

```toml
[dependencies]
s2-spec = { path = "../s2/crates/s2-spec" }
s2-engine = { path = "../s2/crates/s2-engine" }
linqr = { path = "../LinqR/core/linqr", features = ["policy"] }

[target.'cfg(windows)'.dependencies]
s2-adapter-windows = { path = "../s2/crates/s2-adapter-windows" }

[target.'cfg(target_os = "linux")'.dependencies]
s2-adapter-linux = { path = "../s2/crates/s2-adapter-linux" }
```

### Direct Typed Introspection + Compiled `LinqR` Queries & Policy Audits

```rust
use linqr::prelude::*;
use s2_engine::{PlatformAdapter, S2Engine};
use s2_spec::{DeviceRecord, MemoryMedium};
use std::sync::Arc;

fn native_adapter() -> Arc<dyn PlatformAdapter> {
    #[cfg(windows)]
    {
        Arc::new(s2_adapter_windows::WindowsAdapter::new())
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(s2_adapter_linux::LinuxAdapter::new())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = native_adapter();

    // 1. Check true dedicated GPU VRAM without double-counting shared apertures
    let pools = adapter.memory_pools()?;
    for vram in pools.iter().filter(|p| p.medium == MemoryMedium::vram) {
        println!(
            "{}: {} MiB free / {} MiB total ({:?})",
            vram.adapter, vram.available_mb, vram.total_mb, vram.pressure
        );
    }

    // 2. Run typed LinqR queries and compiled #[rules] policy audits on hardware devices
    let (devices, _exports) = adapter.devices()?;
    let bottlenecked = (&devices).query(|d| d.bus.bottlenecked).run()?;
    let violations = (&devices).audit(&DeviceRecord::policy()).run()?;
    println!(
        "bottlenecked links: {}, policy violations: {}",
        bottlenecked.len(),
        violations.len()
    );

    // 3. Or embed the full S2Engine for Shell-Native LINQ, doctor audits, and ask/describe
    let engine = S2Engine::new(adapter);
    let doctor = engine.execute_str("doctor")?;
    println!("{}", serde_json::to_string_pretty(&doctor)?);

    Ok(())
}
```
