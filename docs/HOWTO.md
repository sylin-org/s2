# S² practical recipes and how-to guide

Start with [the quickstart](QUICKSTART.md) to install `s2`. To work from
source, run `cargo build --locked` at the root of the S² checkout with
Rust 1.92 or newer. Cargo fetches the pinned LinqR and `koi-wire` revisions.

The examples assume `s2` is on your path. Quote shell operators or use
`gt` and `lt` for comparisons. The multiline `curl` examples use POSIX shell syntax.

Run `s2` for a quick host summary and `s2 help` to choose a task. Try
`s2 batteries`, `s2 thermals`, `s2 conditions` and `s2 diagnostics` for
hardware checks. For software, use `s2 packages`, `s2 updates` and
`s2 suggestions`. The same filters work across your fleet.

```sh
s2 lan/all updates where security=true count
s2 thermals orderby temperature_c desc take 3 select sensor,temperature_c --json
```

## 1. Hardware and bottleneck triage

### Inspect GPU PCIe link physics, VRAM, and driver binding

```bash
# GPU hardware adapter details (PCIe Gen/lanes, VRAM, backing driver service & version)
s2 devices where class=gpu select id,name,vendor,link_detail,vram_mb,driver_service,driver_version

# Live dedicated GPU VRAM vs. shared GPU aperture vs. DRAM & commit pools
s2 memory
s2 memory where medium=vram

# Check for >= 8 GiB free discrete VRAM (great for local LLM placement scripts)
s2 memory having pools where medium=vram and available_mb ge 8192
```

### Catch USB 2.0 / 3.0 cable downgrades and NIC link bottlenecks

Stage-2 synthesis sets `bus.bottlenecked = true` whenever negotiated `bus.speed_mbps < bus.max_mbps`, and classifies physical geometry via `port.connector` (`pcie | m2_nvme | usb_c | usb_a | sata | display_out | wireless | internal | virtual_port | unknown`):

```bash
# All bottlenecked physical links (e.g. 2.5GbE NIC at 1000 Mbps, USB 3.0 dock/adapter on USB 2.0 480 Mbps)
s2 devices where bus.bottlenecked select id,name,class,port.connector,bus.speed_mbps,bus.max_mbps,link_detail

# Filter specifically for bottlenecked USB-C or USB-A links
s2 devices where port.connector=usb_c and bus.bottlenecked
s2 devices where port.connector=usb_a and bus.bottlenecked

# Audit both degraded drivers (non-zero Win32 CM_PROB_*) AND link bottlenecks in one shot
s2 devices where binding=degraded or bus.bottlenecked select id,name,binding,problem_code,problem_reason,link_detail
```

### Trace disk-to-volume exports and hardware parent trees

```bash
# Find physical storage devices exporting mounted volumes (`storage/c`, `storage/e`, etc.)
s2 devices having exports where domain=storage select id,name,parent_id,link_detail,export_target

# Correlate with volume filesystem, bus transport, headroom, and NTFS VSS / ZFS snapshot capability
s2 storage select id,mount,label,filesystem,bus,available_mb,total_mb,pressure,vss_capable

# Inspect the full untruncated vertical card for a single device (including parent_id & native_instance_id)
s2 device disk-2

# Walk up to its parent controller node using parent_id (e.g. disk-7)
s2 device disk-7
```

### Cross-domain kernel driver lookup (`devices` to `driver_service` to `services`)

Each hardware device lists its backing kernel or userland service in `driver_service`, which you can look up in `O(1)` inside `services`:

```bash
# Step 1: Identify the backing driver_service for storage controllers or GPUs
s2 devices where class=storage select id,name,parent_id,driver_service,driver_version

# Step 2: Inspect the kernel driver record directly in `services`
s2 service stornvme
```

`s2 service stornvme` returns the full `kernel_driver` card (`category: hardware_driver`, `service_kind: kernel_driver`, `status: up`, `binary_path: \SystemRoot\System32\drivers\stornvme.sys`).

### Summarize groups or keep the top rows

```sh
s2 processes groupby status aggregate count
s2 processes group_by status aggregate '{"n":{"op":"count"},"total":{"op":"sum","field":"working_set_mb"},"average":{"op":"avg","field":"working_set_mb"}}'
s2 processes per_group status orderby working_set_mb desc take 1
```

The first two queries return one summary per status. The second names each
aggregate in a JSON argument quoted for a POSIX shell. The last query keeps
the largest process in each status. Change `take 1` to `take 3` for the top
three original rows per status.

### Find processes with or without listening sockets

```sh
s2 processes having sockets where state=listen
s2 processes without sockets where state=listen
```

The predicate applies to the child sockets. The first query returns each
matching process once, even if it owns several listeners. The second keeps
processes with no matching socket. S² uses LinqR's native `with` and
`without` joins. The positive shell keyword is `having`. Both sources need
access grants and the caller must be allowed to use the join key. The engine
rejects more than 5,000 combined parent and child rows before filtering.
A smaller output `take` cannot reduce that input budget.

### Continue a page

```sh
s2 services orderby id take 1 page --json
```

Read `rows` in the `kind: "query_page"` response. When `has_more` is true,
copy `next_cursor` into the shell variable `cursor` and continue.

```sh
s2 services orderby id take 1 cursor "$cursor" --json
```

Treat the token as opaque. Keep the same domain, filter, ordering and page
size. Choose a stable order with a unique key. A live inventory can change
between requests.

## 2. Service lifecycle and safety audits

### O(1) point lookup and semantic categories

S² assigns each service a normalized `category`:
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

### Audit wildcard-exposed services by memory footprint

```bash
# Services listening on wildcard interfaces, ranked by resident working-set memory
s2 services where exposure=wildcard orderby working_set_mb desc select id,working_set_mb,listening_ports,exposure,account

# Cross-check exact listening ports and owning processes in `sockets`
s2 sockets where exposure=wildcard orderby port asc select protocol,local_addr,port,pid,process_name
```

### Direct dependencies vs. transitive blast radius

`having dependencies` matches direct 1-hop dependencies, while `--dry-run` computes the full transitive running blast radius:

```bash
# Direct 1-hop services that list RpcSs in their dependency edges
s2 services having dependencies where target_id=RpcSs select id,status,category

# Count direct dependents
s2 services having dependencies where target_id=RpcSs count

# Transitive blast radius: computes EVERY running service impacted if RpcSs stops
s2 service RpcSs stop --dry-run
```

### Safe dry-run planning (`start`, `stop`, `restart`, `enable`, `disable`)

```bash
# Preview startup config changes without modifying SCM / systemd / OpenRC / runit / rc.d
s2 service Spooler disable --dry-run
s2 service Spooler enable --dry-run

# Preview a restart with backend, privilege check, and native command
s2 service Spooler restart --dry-run
```

### Mutate-then-watch convergence

Combine a lifecycle verb with `then watch ... within <dur>` to verify post-condition convergence in one sequential batch:

```bash
# Dry-run plan followed by a bounded convergence watch
s2 service Spooler restart --dry-run then watch service Spooler within 5s

# Live restart + race-free post-condition convergence (requires elevated privileges)
s2 service Spooler restart then watch service Spooler where status=up within 10s
```

## 3. Watch streams and automation

### CLI NDJSON streams for desktop bars and scripts (`Waybar`, `Quickshell`, `Yasb`, `Zebar`, `jq`)

Use `--changes-only` (alias `--no-initial`) to skip the initial full dump and emit only field deltas, and `select` to keep payloads small:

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

### Web SSE streams (`GET /api/v1/s2?c=watch ...`)

Start `s2 serve --port 7722` and subscribe over Server-Sent Events (`text/event-stream`):

```bash
# Stream 5 process delta events (--changes-only skips initial snapshot), then exit cleanly on `event: done`
curl -s -N -H "Accept: text/event-stream" \
  "http://localhost:7722/api/v1/s2?c=watch%20processes%20--changes-only%20every%20250ms%20take%205%20select%20id,name,working_set_mb"

# Watch a single service for 15 seconds with keep-alive heartbeats
curl -s -N -H "Accept: text/event-stream" \
  "http://localhost:7722/api/v1/s2?c=watch%20service%20Spooler%20within%2015s"
```

SSE frame fields:
- `event:` is one of `snapshot`, `added`, `changed`, `removed`, `heartbeat`, `s2_error`, or terminal `done` (`data: {"reason":"complete"}`).
- `id:` carries the monotonic event sequence number (`ev.seq`).
- `data:` is the compact JSON `S2StreamEvent` (`seq`, `timestamp_ms`, `domain`, `event`, `key`, `changed_fields`, `row`).

### Count arrivals or require a sustained match

```sh
s2 watch events window 10m at_least 3
s2 watch metrics where current_value gt 80 for 10s
```

The window counts matching arrivals or changes in the last ten minutes.
The initial baseline and removals do not count. LinqR's `Feed::window`
uses explicit arrivals and ticks and caps the window at 5,000 entries.
The second watch tracks time separately for each metric key. It emits
once on a fresh qualifying sample after ten seconds. A missing key or a
value at or below 80 resets that key's timer. Use `within` to limit the
whole watch's lifetime.

### Watch a typed inventory

Use `take` to limit the number of events and `within` to limit elapsed time.
For example, inspect one observation and then watch for changes to installed packages.

```sh
s2 watch system.power.telemetry select source take 1 within 5s
s2 watch system.packages select name,version every 30s --changes-only within 5m
```

Services, processes, sockets and typed Tier-0 collections use a shared
`Router<T>`. The latter include package inventories, updates, suggestions and
managers, power telemetry, thermal readings, batteries, coverage, inhibitors,
readiness, history, diagnostics, sessions and Wake-on-LAN interfaces and cache.

Subscriptions in the same engine can share a sampler for the same source,
point key and interval. Each caller must have read and stream access.
An edit confined to hidden or unselected fields produces no change event.
If the consumer falls behind, reconnect to get a fresh baseline. Ambiguous
duplicate identities cause an error. The last disconnect stops sampling,
although a blocking read already in progress can finish.

For audio spectrum and display capture, `select` limits scalar fields and
lets you request `bands`, `channels` or `data_b64` explicitly. File-backed
images use `linqr-fs` notifications while watched, with a polling fallback.

## 4. Using `s2` via HTTP (`/api/v1/*`) and `WireQuery` JSON AST

Start the HTTP server (binds `localhost:7722` by default):

```bash
s2 serve --port 7722
```

All commands flow through `/api/v1/s2`, paired with dedicated endpoints for policy (`/api/v1/policy`), fleet tiles (`/api/v1/tile/{target}`), Koi status (`/api/v1/koi`), codec metadata (`/api/v1/codec`, `/api/v1/proto/{entity}`), and MCP (`POST /mcp`).

### Content-negotiated root and cold discovery

```bash
# Agents / scripts (default JSON discovery manifest)
curl -s http://localhost:7722/

# Embedded HTML Web Console (open in browser or request text/html)
curl -s -H "Accept: text/html" http://localhost:7722/ | head -n 5

# Cold zero-I/O schema & natural-language intent commands via GET /api/v1/s2
curl -s "http://localhost:7722/api/v1/s2?c=describe"
curl -s "http://localhost:7722/api/v1/s2?c=describe%20services"
curl -s "http://localhost:7722/api/v1/s2?c=ask%20gpu%20vram"
curl -s -X POST http://localhost:7722/api/v1/s2 \
  -H "Content-Type: application/json" \
  -d '{"c":"ask bottlenecked usb devices"}'
```

### Triage, doctor, point lookups, and query-string LINQ

`GET /api/v1/s2?c=<command>` runs reads, queries, `--dry-run` plans, and watch streams (live mutations are rejected with `HTTP 405` on `GET` for CSRF safety):

```bash
# Host rollup & compiled LinqR doctor audit
curl -s "http://localhost:7722/api/v1/s2?c=this"
curl -s "http://localhost:7722/api/v1/s2?c=doctor"

# Filtered Shell-Native LINQ queries
curl -s "http://localhost:7722/api/v1/s2?c=services%20where%20status=up%20take%205%20select%20id,category"
curl -s "http://localhost:7722/api/v1/s2?c=processes%20orderby%20working_set_mb%20desc%20take%205%20select%20id,name,working_set_mb"

# O(1) point lookup
curl -s "http://localhost:7722/api/v1/s2?c=service%20EventLog"
```

### `POST /api/v1/s2` (Shell-Native LINQ or versioned `WireQuery` AST)

`POST /api/v1/s2` accepts either a command string (`c` or `cmd`, with optional `"dry_run": true`) or a versioned `linqr-wire` `WireQuery` JSON payload (`"version": 1`):

```bash
# Execute a Shell-Native LINQ command (including dry-run plans, `also` batches, or live mutations)
curl -s -X POST http://localhost:7722/api/v1/s2 \
  -H "Content-Type: application/json" \
  -d '{"c":"service RpcSs stop --dry-run"}'

# Execute a structured linqr-wire WireQuery JSON AST
curl -s -X POST http://localhost:7722/api/v1/s2 \
  -H "Content-Type: application/json" \
  -d '{
    "version": 1,
    "domain": "services",
    "wire_query": {
      "filter": { "field": "status", "op": "eq", "value": "up" },
      "order_by": [{ "field": "working_set_mb", "dir": "desc" }],
      "take": 5,
      "select": ["id", "status", "working_set_mb", "category"]
    }
  }'

# Query bottlenecked devices with a structured WireQuery
curl -s -X POST http://localhost:7722/api/v1/s2 \
  -H "Content-Type: application/json" \
  -d '{
    "version": 1,
    "domain": "devices",
    "wire_query": {
      "filter": { "field": "bus.bottlenecked", "op": "eq", "value": true },
      "select": ["id", "name", "port.connector", "link_detail"]
    }
  }'
```

## 5. Wiring `s2 mcp` into AI coding and ops agents

`s2 mcp` runs a stateless, daemonless JSON-RPC 2.0 MCP server over `stdin`/`stdout` exposing two tools (`s2_discover` and `s2_exec`). Pass `--read-only` to block live mutations (while still allowing `--dry-run` plans) and advertise `readOnlyHint: true` on `s2_exec`.

### Choosing CLI vs. stdio MCP vs. Streamable HTTP MCP

| Transport | Best for | Output format | Safety controls |
| :--- | :--- | :--- | :--- |
| CLI (`s2 ...`) | Agents that already have shell access (Claude Code, Codex, local shell loops) | Human text on TTY; JSON with `--json --compact` | Caller OS token + `--dry-run` |
| Stdio MCP (`s2 mcp --read-only`) | Claude Desktop, Cursor, Windsurf, sandboxed local agents | Compact JSON string inside `result.content[0].text` | `--read-only`, `--posture`, `CapabilityPolicy`, MCP tool annotations |
| Streamable HTTP MCP (`POST /mcp`) | Remote agents over LAN or ordinary Koi HTTPS (`s2 serve --read-only`) | Compact JSON string inside `result.content[0].text` | `--read-only`, `--locked`, `CapabilityPolicy`, `Host`/`Origin` checks |

### Client configurations

Claude Code:

```bash
claude mcp add s2 -- s2 mcp --read-only
```

Claude Desktop (`claude_desktop_config.json`) or Cursor (`.cursor/mcp.json`):

```json
{
  "mcpServers": {
    "s2": {
      "command": "s2",
      "args": ["mcp", "--read-only"]
    }
  }
}
```

On Windows without `s2.exe` on `PATH`, point `"command"` at your installed path such as `"C:\\Users\\<you>\\.s2\\bin\\s2.exe"`. For remote MCP over HTTP or ordinary Koi HTTPS, see [Streamable HTTP MCP (`POST /mcp`)](#connecting-remote-mcp-clients-via-streamable-http-post-mcp).

### Discover the caller's schema before execution

The [shared MCP dispatcher](../crates/s2-engine/src/mcp.rs) handles both
stdio and `POST /mcp`. Ask `tools/list` for domain metadata and read-only
annotations on the current connection. Then use `s2_discover` in describe
mode to retrieve `wire_tool` for a permitted domain. The [codec registry](CODEC.md#caller-scoped-discovery)
covers 41 entities. A caller may see fewer.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}
```

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"s2_discover","arguments":{"mode":"describe","domain":"processes"}}}
```

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"s2_exec","arguments":{"domain":"processes","wire_query":{"select":["id","name"],"take":5}}}}
```

Read the JSON payload in `result.content[0].text` and check `result.isError`.
For a LAN caller with process read access, discovery omits `exe_path`. Explicitly selecting it yields
a masked value and using it in `where` is rejected. Do not reuse a schema
from a more privileged session.

Example `tools/call` error response (`isError: true`, self-correcting error or read-only refusal):

```json
{
  "jsonrpc": "2.0",
  "id": 4,
  "result": {
    "content": [{ "type": "text", "text": "mutations are disabled in read-only MCP mode (`s2 mcp --read-only`). Append `--dry-run` to preview the mutation plan without modifying host state." }],
    "isError": true
  }
}
```

Streaming `watch` is rejected on synchronous MCP `tools/call` with an error pointing callers to CLI `s2 watch ...` or SSE `GET /api/v1/s2?c=watch%20<domain>`.

### Minimal Python loop for Ollama / OpenAI tool calling

Call a running `s2 serve --read-only` directly from a Python agent tool handler via `POST /api/v1/s2`:

```python
import json, urllib.request

def s2_exec(cmd: str) -> dict:
    req = urllib.request.Request(
        "http://localhost:7722/api/v1/s2",
        data=json.dumps({"c": cmd}).encode(),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=10) as resp:
        return json.loads(resp.read())

# Register `s2_exec(cmd)` as one tool in your Ollama / OpenAI tool schema:
print(s2_exec("doctor"))
print(s2_exec("memory where medium=vram"))
```

### Local stdio smoke test

Verify `s2 mcp --read-only` directly from a shell:

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"s2_discover","arguments":{"mode":"ask","intent":"gpu vram"}}}' \
  | s2 mcp --read-only
```

## 6. Koi mesh

### Koi companion settings

Set these variables in the process that runs `s2`. If S² runs as a service, configure its service environment. A shell export affects only programs launched from that shell.

| Variable | Behavior |
| --- | --- |
| `KOI_URL` | HTTP base URL of the Koi API, without `/v1`. Defaults to `http://127.0.0.1:5641`. Use a numeric loopback address for member calls and credentials. |
| `KOI_DISABLED=1` | Disables Koi probes, registration and member calls. S² can still discover LAN peers over mDNS. For one server invocation, use `s2 serve --no-koi`. |
| `KOI_TOKEN_FILE` | Path to a private file containing the local API bearer. Omit it for a daemon that accepts unauthenticated local requests. |

For compatibility, S² checks `S2_KOI_URL` when `KOI_URL` is unset or blank. Either `KOI_DISABLED` or its legacy equivalent `S2_NO_KOI` disables integration when set to `1` or `true`, ignoring case.

To use an authenticated daemon, point S² at an existing file readable by the account running S². Substitute the actual path in these examples.

```sh
KOI_URL=http://127.0.0.1:5641 KOI_TOKEN_FILE="$HOME/.config/koi/api.token" s2 explain s2
KOI_DISABLED=1 s2 serve --read-only
```

```powershell
$env:KOI_URL = "http://127.0.0.1:5641"
$env:KOI_TOKEN_FILE = "$HOME\.config\koi\api.token"
s2 explain s2
```

The file must be a regular file of at most 4,096 bytes. S² trims surrounding whitespace and requires a nonempty token of printable ASCII characters with no spaces. On Unix use `chmod 600`. On Windows restrict the file ACL to the account running S². S² rejects symlinks, Windows reparse points and Unix files with group or other permissions. Use a literal loopback IP without a path. S² rejects an invalid token file and never forwards the bearer to fleet peers.

### Publish the server

```sh
s2 serve --port 7722 --read-only
```

With Operator access to Koi, S² registers a separate loopback upstream for `https://s2.<machine>.<suffix>`. Keep the local console port out of proxy mappings. A scoped workload token alone cannot create an Operator route.

S² publishes `s2-web` and `s2-mcp` together. It batches listener readiness for both endpoints with the separate `s2.doctor` host health report. If the batch endpoint returns HTTP 404, S² sends individual reports. The server can start before Koi and uses `/v1/lifecycle` to [restore the offers after a restart](findings/verified-fleet-routes.md#automatic-offer-recovery). On shutdown it attempts to withdraw its offers and route.

### Check a member route

```sh
s2 lan cards
s2 lan cards where trust=verified
s2 lan/all metrics --json
```

A `verified` card identifies a machine in the signed roster. An `ambient` card comes from ordinary discovery. A verified machine can still be unreachable. Check the local Koi API’s `GET /v1/peers/s2` response for current coverage, `roster_stale: false`, a verified remote identity and `member_callable: true`. If `endpoint_ready` is `false`, check the remote listener. Verify that the elevated S² service runs on both machines.

The pure-Rust `koi-wire` client opens a `KOI/2` member connection through local Koi. Koi proves both machine identities. S² checks the requested name and key before sending the query. A failed call returns a host error without a retry over ambient HTTP. If an older daemon returns HTTP 404 for peer inventory, S² looks up the roster and HTTPS routes separately.

In the [local Web Console](http://127.0.0.1:7722/), choose **Live via Koi** on a verified card to use the member path. The receiver enforces its `mesh` policy on each request. Opening the ordinary HTTPS URL directly gives `lan` access. See [caller classification](../SECURITY.md#trust-rings-and-caller-classification).

### Trace a failed connection

Give `s2 explain` a name, URL or port. Koi can identify the local upstream
even if no space is published. If a connection was refused, check for a
missing listener, a stopped service and its exit code. The trace also shows
owning processes and active host warnings. A warning alone does not establish
the cause. The diagnosis suggests what to inspect next. With Koi offline or
`KOI_DISABLED=1`, the local checks still run.

```sh
s2 explain https://api.example.test --json
```

```bash
# Trace the S² service/route or a specific listening port end-to-end
s2 explain s2
s2 explain 7722

# Equivalent HTTP endpoint
curl -s "http://localhost:7722/api/v1/s2?c=explain%20s2"
curl -s "http://localhost:7722/api/v1/s2?c=explain%207722"

# Dry-run service mutations also enrich MutationReceipt.horizontal_routes with any Koi HTTPS routes riding on that host/port
s2 service Spooler stop --dry-run --json
```

### Connecting remote MCP clients via Streamable HTTP (`POST /mcp`)

Use `http://127.0.0.1:7722/mcp` for a local Streamable HTTP client. If you connect through `https://s2.<machine>.<suffix>/mcp`, the server applies its `lan` policy. The `--read-only` clamp applies to both.

```json
{
  "mcpServers": {
    "s2-local": {
      "url": "http://127.0.0.1:7722/mcp"
    }
  }
}
```

## 7. Embedding `s2-spec` and `s2-adapter-*` as a Rust `sysinfo` library

Rust applications (TUIs, game launchers, local AI runners checking discrete VRAM, build orchestrators) can embed the adapters and `S2Engine` directly without spawning a subprocess.

This example assumes the application and `s2` are adjacent directories.
Cargo fetches LinqR from Git. Use the same revision as [S²](../Cargo.toml)
so both projects share the same Rust types. For changes to LinqR itself,
see [the local override](../CONTRIBUTING.md#local-linqr-development).
Cargo reads patches from the consuming workspace.

The three adapters depend on `s2-engine`. Cargo combines the features they
request. `PlatformAdapter` methods block, so call them through
`tokio::task::spawn_blocking` in an async application.

### `Cargo.toml`

```toml
[package]
name = "host-inspector"
version = "0.1.0"
edition = "2024"
rust-version = "1.92"

[dependencies]
s2-spec = { path = "../s2/crates/s2-spec" }
s2-engine = { path = "../s2/crates/s2-engine" }
linqr = { git = "https://github.com/sylin-org/LinqR", tag = "v0.3.0", features = ["policy"] }
serde_json = "1"

[target.'cfg(windows)'.dependencies]
s2-adapter-windows = { path = "../s2/crates/s2-adapter-windows" }

[target.'cfg(target_os = "linux")'.dependencies]
s2-adapter-linux = { path = "../s2/crates/s2-adapter-linux" }

[target.'cfg(target_os = "freebsd")'.dependencies]
s2-adapter-freebsd = { path = "../s2/crates/s2-adapter-freebsd" }
```

### Direct typed introspection and compiled `LinqR` queries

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
    #[cfg(target_os = "freebsd")]
    {
        Arc::new(s2_adapter_freebsd::FreeBsdAdapter::new())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "freebsd")))]
    {
        compile_error!("This example requires Windows, Linux or FreeBSD")
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = native_adapter();

    // 1. Check dedicated GPU VRAM, honoring measurement provenance (never treat capacity_only as 100% free)
    let pools = adapter.memory_pools()?;
    for vram in pools.iter().filter(|p| p.medium == MemoryMedium::vram) {
        if vram.available_measured {
            println!(
                "{}: {} MiB free / {} MiB total ({:?}, source: {:?})",
                vram.adapter, vram.available_mb, vram.total_mb, vram.pressure, vram.measurement_kind
            );
        } else {
            println!(
                "{}: {} MiB total (live usage unmeasured: {:?})",
                vram.adapter, vram.total_mb, vram.measurement_kind
            );
        }
    }

    // 2. Run typed LinqR queries and compiled #[rules] policy audits on hardware devices
    let (devices, _exports) = adapter.devices()?;
    let bottlenecked = devices.query(|d| d.bus.bottlenecked).all()?;
    let violations = devices.audit(&DeviceRecord::policy())?;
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

### Automatic startup and server logs

Place the executable in its permanent location first. Preview is the default.
Use a port that is free and review the account, command and destination.
The server binds to loopback. The startup plan carries `KOI_URL`,
`KOI_TOKEN_FILE` and `KOI_DISABLED` when set. Ensure the selected account
can read the token file. The plan never reads its contents.

```sh
s2 install --user --read-only --posture local_only --port 7722
s2 install --user --read-only --posture local_only --port 7722 --apply
s2 logs --tail 30 --follow
s2 uninstall --user
s2 uninstall --user --apply
```

| Platform | User scope (default) | Machine scope |
| --- | --- | --- |
| Windows | Scheduled Task at sign-in | SYSTEM task at startup |
| Linux | `~/.config/systemd/user/s2.service` under the user manager | `/etc/systemd/system/s2.service` |
| FreeBSD | `~/.local/etc/rc.d/s2` with a user crontab `@reboot` entry | `/usr/local/etc/rc.d/s2` with `s2_enable` |

Use `--machine` with an administrator-owned binary and configuration.
Applying machine changes requires Administrator or root. Use the same scope
to uninstall. Remove the existing startup definition before changing options.
Removing startup leaves the binary, policy, logs and history in place.

`s2 serve` writes startup and HTTP status events to `~/.s2/s2.log` under
the server account. Each line is JSON. Headers, URLs, query text and bodies
are excluded. The file rotates at 5 MiB and keeps one previous file,
`s2.log.1`. On Unix the logs are private to the owner. Pass `--no-log-file`
to disable file logging. To use another directory, pass `--log-dir DIR` to
both `s2 serve` and `s2 logs`. The reader shows the last 50 lines by default.
Use `--tail 0 --follow` for new events only. Press Ctrl+C to stop following.

### Embedding options and history

The engine enables `media` and `fleet` by default. For a query-only host,
set `default-features = false` on `s2-engine`. Enable `media` for capture
and file notifications or `fleet` for cross-host execution. Inspect the
final feature set with `cargo tree -e features -i s2-engine`.

The optional `history` feature adds a local flight recorder backed by
`linqr-sqlite`. From a checkout, build the CLI and run the resulting binary.

```sh
cargo build -p s2-cli --features history
# Start a recorder in a private directory
./target/debug/s2 serve --history ./observations.db
# In another terminal
./target/debug/s2 history --db ./observations.db --since 24h --json
./target/debug/s2 history --db ./observations.db --domain services
./target/debug/s2 history record processes
./target/debug/s2 history processes orderby id select id,name
```

The server records a host snapshot at startup and every five minutes while
`--history` is active. `s2 history` lists journal entries and snapshot anomaly
keys. `--domain` selects matching sample sources and anomalies. Omitting
`--db` selects `~/.s2/history.db`. The default binary explains the build
switch and includes no SQLite code.

With that binary on `PATH`, `s2 history record processes` records one
snapshot. It requires a writable local session. Repeat explicitly to sample
again. `s2 history processes` queries the existing file. A process ID may
appear more than once because observations have distinct sequence keys.
The other telemetry domains are `services`, `storage`, `memory`, `devices`,
`sockets` and `metrics`.

The default `~/.s2/history.db` shares a cap of 10,000 journal rows across
domains, snapshots, receipts and transitions. A write evicts old rows in
the same transaction. Opening the store calls `Dataset::verify()` and fails
on schema drift. Recording stops when the server exits. Embedders can attach a
store with `S2Engine::with_history` and should keep blocking SQLite calls
off async workers. Reads apply the live ring permit. History rejects live
cursors, point keys and `having`. [Protect the database and its backups](../SECURITY.md#query-traces-and-stored-observations).

## 8. OS and desktop controls and MIME-agnostic clipboard (`get`, `set`, `run`)

Use a dot for a property, `.inventory` for a list and a slash for an instance. See [resource queries](namespaces/USAGE.md) and the [full manifest](namespaces/MANIFEST.md).

```bash
# Discover every live capability supported on this OS / session
s2 capabilities

# Audio (Win32 WASAPI Core Audio / Linux PipeWire & PulseAudio / FreeBSD OSS)
s2 get playback.volume
s2 set playback.volume 0.55
s2 set playback.muted true
s2 get playback.inventory
s2 get recording.inventory

# Appearance (Dark/Light theme, wallpaper, colors; degrades gracefully on headless Linux TTY)
s2 get appearance.theme
s2 set appearance.theme dark
s2 get appearance.background.image

# Clock & NTP sync (always preview actions with --dry-run first)
s2 get clock.local
s2 get clock.timezone
s2 run clock.sync --dry-run
```

### MIME-agnostic clipboard (CLI and HTTP negotiation)

```bash
# List every MIME flavor currently on the OS clipboard
s2 get clipboard.formats

# Read plain text or save a binary PNG directly from the clipboard
s2 get clipboard.content
s2 get clipboard.content image/png --out shot.png

# Push a binary image file (or text) straight into the OS clipboard
s2 set clipboard.content a.jpg
s2 set clipboard.content "hello from s2"

# HTTP equivalents via /api/v1/s2 with Accept: negotiation
curl -s -H "Accept: image/png" "http://localhost:7722/api/v1/s2?c=get%20clipboard.content&format=raw" --output shot.png
curl -s -X POST -H "Content-Type: application/json" \
  -d '{"c":"set clipboard.content \"hello from s2\""}' \
  http://localhost:7722/api/v1/s2
```

## 9. Live audio FFT spectrum and 60 Hz hardware screen capture (`screen.capture`)

### Demand-activated audio spectrum FFT (`watch playback.spectrum`)

Backed by a shared `AudioTapHub` running a pure-Rust 512-point precomputed Hann/twiddle FFT (`bins=3|8|16|24|32`, `layout=mono|stereo|quad|5.1|7.1|native`), measured at 0.23% CPU for 32-bin stereo at 60 fps and 0.41% CPU for 5 concurrent mixed streams at 30 fps (0% idle CPU when no subscribers are connected):

```bash
# Real-time 32-bin stereo loopback spectrum at 60 Hz (auto-heals on Bluetooth/USB disconnect)
s2 watch playback.spectrum bins=32 layout=stereo every 60hz

# Compact 8-bin mono feed encoded as RFC 8742 CBOR-Seq for ESP8266 / LED controllers
s2 watch playback.spectrum bins=8 layout=mono every 30hz as cbor-seq
```

### Still captures, per-monitor portraits, and compression ladder (`screen.capture`)

```bash
# Enumerate connected displays and their monitor IDs (`mon-1`, `mon-2`, ...)
s2 get display.monitors

# Fast 320px thumbnail (`screen.preview` alias, defaults to lossless compression=auto)
s2 get screen.preview --out preview.png

# Full or scaled capture (`width=32..=3840`, `mode=rgb|gray`, `compression=auto|lossless|lossy|none`)
s2 get screen.capture width=640 mode=gray compression=auto --out gray.png

# Per-monitor portrait still using OS hardware JPEG (`windows/wic-jpeg` ~5-7 KB)
s2 get screen.capture/mon-2 width=256 compression=lossy --out portrait.jpg
```

See the [compression settings](CODEC.md#display-compression-ladder-compression)
for the native encoders and their fallbacks.

### 60 Hz raw `multipart/x-mixed-replace` streaming and motion gating

On Windows, S² uses DXGI Desktop Duplication and scales frames in VRAM.
Subscribers share a `DisplayCaptureHub` until the last viewer disconnects.

```bash
# Request a cadence appropriate for the display and network
s2 watch screen.capture width=256 compression=lossy every 15hz as multipart/x-mixed-replace
s2 watch screen.capture width=256 compression=lossy every 30hz as multipart/x-mixed-replace
s2 watch screen.capture width=256 compression=lossy every 60hz as multipart/x-mixed-replace

# Motion-gated Ambilight / low-bandwidth feed (emits only when motion exceeds threshold)
s2 watch screen.capture width=256 compression=lossy where motion gt 0.01 every 60hz as multipart/x-mixed-replace
```

Each multipart boundary frame carries raw PNG or JPEG bytes plus `X-S2-Encoder`, `X-S2-Motion`, `X-S2-Changed-Pct`, `X-S2-Luma`, and `X-S2-Dominant-Color` headers.

#### Browser `<img>`, OBS, VLC, and Home Assistant integration

Because `multipart/x-mixed-replace` uses standard MJPEG/MPNG framing, you can drop the stream URL directly into HTML, OBS Media/Browser Source, VLC, or Home Assistant:

```html
<!-- Zero JavaScript required — native browser multipart rendering -->
<img src="http://localhost:7722/api/v1/s2?c=watch%20screen.capture%20width=256%20compression=lossy%20every%2060hz%20as%20multipart/x-mixed-replace" alt="Live screen preview" />
```

```yaml
# Home Assistant Generic / MJPEG Camera configuration.yaml
camera:
  - platform: mjpeg
    name: Workstation Screen Preview
    mjpeg_url: http://localhost:7722/api/v1/s2?c=watch%20screen.capture%20width=320%20compression=lossy%20every%2015hz%20as%20multipart/x-mixed-replace
```

For the `#live` console, decode frames with `createImageBitmap` and draw them on a `<canvas>`. Actual frame rate depends on the source, encoder and client.

## 10. Unified OS event bus (`system.events`) and self-healing streams

Subscribe to native zero-polling OS push hooks: Windows `IMMNotificationClient` (Bluetooth/USB audio connect, disconnect, and default-endpoint switches) plus kernel `RegNotifyChangeKeyValue` (Dark/Light theme transitions), and Linux `pactl subscribe` (PipeWire/PulseAudio). All events emit as `#[derive(Queryable)]` `SystemEventRecord` rows (`id`, `ts_ms`, `category`, `event`, `target`, `detail`, `source`):

```bash
# Watch all live OS push events
s2 watch events

# Filter Bluetooth/USB audio connect & disconnect events with LinqR
s2 watch events where category=audio.device and (event=connect or event=disconnect)

# Watch display topology or OS appearance transitions
s2 watch events where category=display.monitor
s2 watch events where category=appearance

# Pipe live OS events directly as binary CBOR-Seq or Protobuf v3
s2 watch events as cbor-seq
s2 watch events where category=audio.device as protobuf
```

You can also watch capability collections directly for structural diffs (`snapshot`, `added`, `changed`, `removed`):

```bash
s2 watch audio.devices --changes-only
s2 watch display.monitors --changes-only
s2 watch appearance --changes-only
s2 watch clipboard --changes-only
```

> When Bluetooth headphones power off or a USB DAC is unplugged, Windows raises `AUDCLNT_E_DEVICE_INVALIDATED` on `AudioTapHub` and fires an `audio.device` event on `system.events`. S² re-attaches `watch playback.spectrum` to the active endpoint without dropping subscribers, and the Web Console `#live` view refreshes its audio and monitor dropdowns from `GET /api/v1/s2?c=watch%20events`.

## 11. Binary wire outputs (`as protobuf`, `as cbor`, `as proto`) and hot codec introspection

S²'s load-once [`linqr-codec`](CODEC.md) engine encodes any query or stream to binary wire formats and synthesizes valid `.proto3` contracts from `#[derive(Queryable)]` schemas without `protoc`:

```bash
# Binary Protobuf v3 & CBOR directly from Shell-Native LINQ
s2 processes orderby working_set_mb desc take 10 as protobuf --out procs.pb
s2 services where status=up select id,status,working_set_mb as cbor --out svcs.cbor

# Synthesize live .proto3 schemas for codegen or wire inspection
s2 describe processes as proto
s2 describe events as proto

# HTTP wire negotiation via ?as= or Accept:
curl -s -H "Accept: application/x-protobuf" "http://localhost:7722/api/v1/s2?c=processes%20take%205" --output procs.pb
curl -s "http://localhost:7722/api/v1/s2?c=services%20where%20status=up&as=cbor" --output svcs.cbor
curl -s http://localhost:7722/api/v1/proto/events
curl -s http://localhost:7722/api/v1/proto/processes

# Inspect the hot codec grammar manifest, live plan cache hit rate, and detected display encoders
# (also surfaced in the Web Console under Settings > Daemon & safety)
curl -s http://localhost:7722/api/v1/codec
```

## 12. 4-ring privacy policy (`Settings > Policy` and `/api/v1/policy`)

Every capability namespace and core telemetry domain is guarded by a 4-ring by 4-verb policy (`off < local < mesh < lan` across `read`, `stream`, `write`, and `run`) stored in `~/.s2/policy.json` (`0600` on Unix; fails closed to `local_only` if malformed), with `Host`/`Origin` CSRF/DNS-rebinding checks and automatic write/run clamping under `s2 serve --read-only` or `--locked`. Four postures are available (`local_only`, `trusted_mesh` default, `trusted_mesh_ops`, `open_lan_read`). See [SECURITY.md](../SECURITY.md) for the full threat model and schema.

| Sensitive namespace | Built-in default | Rationale |
| :--- | :--- | :--- |
| `system.display.capture` / `system.display.preview` / `system.display.virtual` | `read=local`, `stream=local` | Screen content and virtual displays stay loopback-only unless widened. |
| `system.console` | `read=local`, `stream=local`, `write=off`, `run=off` | Kernel virtual console buffers (`/dev/vcsa*`/`/dev/vcsu*`) stay local and read-only by default. |
| `system.file.read` | `read=local`, `stream=local` | Local media and image file sources do not cross network rings. |
| `system.audio.devices.recording` | `read=local`, `stream=local` | Microphone enumeration and capture stay local by default. |
| `system.clipboard` | `read=local`, `stream=off` | Clipboard contents stay local and are never streamed by default. |
| `system.audio.spectrum` | `stream=mesh` | Frequency-domain FFT bars (non-reversible audio) are allowed across trusted Koi mesh peers. |

### Testing member screen access

Use [automatic member routing](findings/automatic-members.md) to check the receiver’s `mesh` policy. Open the direct local console with `s2 launch` to check `local` permissions.

Check `GET /api/v1/policy` through each connection. A member should see `caller_ring=mesh` and must be denied policy edits. Use the local console to grant preview reads and capture streams independently.

### Reload policy file edits

```sh
S2_POLICY_HOT_RELOAD=1 s2 serve
```

This POSIX shell command opts the server into `linqr-fs` notifications
for `~/.s2/policy.json`. A valid edit advances the policy epoch. Malformed
or oversized input leaves the previous policy active. Keep the file within
1 MiB. [Startup handling](../SECURITY.md#persistence-and-fail-closed-behavior)
is different when there is no previous policy.

## 13. OS-aware host setup and readiness (`s2 setup` and `/api/v1/s2`)

Inspect firewall ports (`7722/tcp`, `5353/udp`), privilege boundaries (`tty` group, `CAP_DAC_READ_SEARCH`, `doas`/`sudo`), media and virtual-display runtimes, and daemon persistence without mutating declarative configs silently:

```bash
# Read-only categorized readiness audit (network, privileges, media, daemon)
s2 setup --check
s2 setup --check --category privileges
s2 setup --check --json

# Interactive consent-driven apply (never edits NixOS configuration.nix or pf.conf silently)
s2 setup --apply

# HTTP read-only equivalent
curl -s "http://localhost:7722/api/v1/s2?c=setup%20--category%20privileges"
```

### Optional package suggestions

Open a machine's **Packages → Suggested** tab or choose **Suggested packages** beside its capabilities. Check one or more rows and choose **Preview install**. Review the host, selected packages and native command before choosing **Install selected**. Changing the selection invalidates the preview. Read-only hosts still allow inspection and planning when policy permits. The Fleet view has a read-only preset for comparing suggestions across machines.

```bash
s2 packages.suggestions
s2 packages.suggestions where benefit=accelerate select id,name,helper,reason
s2 lan/all packages.suggestions where category=media
s2 run packages.suggestions.install --dry-run
s2 run packages.suggestions.install preview-jpeg --dry-run
```

An ID identifies a feature. The target maps it to its own native package. For example, on Debian the `preview-jpeg` suggestion installs `libjpeg-turbo-progs` for `cjpeg`. Run the following only when those IDs appear on the selected machine and you want the change.

```bash
s2 run packages.suggestions.install preview-jpeg
s2 run packages.suggestions.install preview-jpeg media-codecs
```

**Omitting IDs on a live install selects every currently installable suggestion.** A dry run shows the native command. The package manager resolves dependencies when applying it. The target checks the IDs again before execution, so an unknown, manual or stale selection rejects the whole request. An empty eligible set returns `no_change`. After a successful install, inspect `current.remaining_ids` and query again if helpers remain missing. The existing package install policy, elevation and read-only restrictions apply.

Filter by category to see which machines could benefit from the same kind of tool.

```bash
s2 lan/all packages.suggestions where category=storage select id,name,manager,installable
s2 packages.suggestions where category=power
s2 run packages.suggestions.install power-wol --dry-run
```

| Category | Evidence and suggested tools |
| --- | --- |
| `acceleration` | Linux and FreeBSD render nodes can qualify for `vainfo` to inspect VA-API profiles. Linux can also suggest a missing i965 or iHD driver for selected Intel device IDs on apt, apk and pacman. |
| `sensors` | Linux hardware monitor inputs qualify for `sensors`. S² does not run sensor detection or load kernel modules. |
| `storage` | Internal Linux ATA disks, FreeBSD ATA/NVMe devices and fixed Windows SATA/NVMe volumes qualify for `smartctl`. Linux PCIe NVMe devices qualify for `nvme-cli`. |
| `power` | Linux kernel energy counters or a system battery qualify for PowerTOP. A wired device in sysfs qualifies for `ethtool` (`power-wol`) when the helper is missing. S² reads magic-packet support and settings without enabling wake or changing power management. |
| `media` | Display, audio and active session evidence can qualify a machine for capture, clipboard or codec helpers. |

Discovery checks local evidence and missing tools. It does not open drives for diagnostics, test video codecs or contact repositories. These recommendations describe optional external tools and drivers. Installation alone does not add S² telemetry or guarantee acceleration. Review the native package's dependencies and service defaults before applying. WinGet runs one exact ID at a time. If a later command fails, earlier installs may remain.

Benefits are `enable`, `accelerate` and `extend`. The `installable` flag describes native manager support. Repository availability and caller permission can still affect execution. On declarative hosts review the package names in your configuration. Missing suggestions do not affect readiness. The local `s2 setup --check` summary is informational and the suggestion list is never passed to `setup --apply`.

### Read power and hardware diagnostics

Use `power.telemetry` for an inexpensive snapshot of each host. Use `diagnostics` when you want the host to run its available read-only probes. Both are LinqR collections. The Fleet console includes shortcuts for comparing power and storage.

```bash
s2 power.telemetry
s2 lan/all power.telemetry select source,plan,governor,suspend_available,hibernate_available
s2 lan/all power.telemetry where battery_present=true select battery_state,battery_percent,time_remaining_minutes
s2 diagnostics where category=sensors select device,metric,value,unit
s2 lan/all diagnostics where category=storage
s2 diagnostics where category=acceleration select device,metric,state
```

A missing measurement is unknown. A machine with no system battery can report `battery_present=false` and null charge or runtime. External power includes AC and charging supplies. A UPS can look like a battery to an operating system. Battery presence alone does not identify a laptop.

| Reading | Interpretation |
| --- | --- |
| `plan`, `governor` | Windows active scheme or Linux power profile, with the Linux CPU 0 governor reported independently. |
| `sleep_states` | Modes exposed by Windows, the Linux kernel or FreeBSD firmware. A listed mode can still be unavailable. |
| `suspend_available`, `hibernate_available` | Windows power API or Linux logind result. A logind challenge stays unknown. FreeBSD reports S3 support and leaves hibernation unknown. These observations do not grant permission or guarantee a safe transition. |
| `battery_percent`, `battery_health_percent` | Charge remaining and full capacity relative to design capacity, where exposed. Linux excludes device batteries and avoids reporting one pack as the aggregate of several. |
| `time_remaining_minutes`, `time_to_full_minutes` | OS estimates or a single-pack Linux estimate using remaining energy and current power, or charge and current. Estimates change with load. |
| `energy_counter` | Cumulative kernel energy in joules. Only compare samples from the same zone. Counters can reset or wrap. |
| `smart_health`, `critical_warning`, `endurance_used` | Selected SMART status, NVMe warning bits and estimated endurance consumed. No self-tests, tuning or raw serial numbers. |
| `encode_profile`, `decode_profile` | Driver-reported VA-API profiles. Benchmark real streams separately. |

The diagnostic query can launch `sensors`, `smartctl`, `nvme smart-log` and `vainfo`. It never starts an idle poller. Linux reads kernel energy counters directly and leaves interactive PowerTOP analysis to the operator. Probes run before the row filter. A missing helper, insufficient permissions, sleeping device or timed-out probe can produce an absent metric or an unavailable state. An empty result is not evidence of healthy hardware.

### Understand current conditions

```sh
s2 conditions
s2 conditions/thermal.pressure --details
s2 lan/all conditions where severity=critical select id,state,evidence
s2 lan/all conditions where state=unknown select id,evidence,source
s2 watch conditions where domain=thermal select id,state,severity every 10s
s2 power.readiness select workload,workload_conditions,continuity,supply,reserve
```

Each condition is an interpretation of current evidence. Use `id` to follow the same question across hosts. `severity` indicates attention needed (info, warning, critical or unknown). `confidence` describes how directly the evidence supports the state. Neither field predicts future failures. `source` points back to a query. Use `--details` for limitations or select the fields you need. A watch polls every five seconds by default. Project just the state and severity to ignore changes in numeric evidence.

| Condition | What it means |
| --- | --- |
| `continuity.reliability` | Two or more unclean endings in up to three prior sessions are concerning. One is interrupted. A short or incomplete history can be unknown. |
| `maintenance.reboot` | The OS reports whether a reboot is required. A pending reboot merits review. |
| `power.schedule` | A pending S² power action can interrupt a job. A timed job may still fit before it. |
| `power.supply` | External power or battery supply when reported. An empty battery inventory alone does not establish the supply. |
| `battery.reserve` | Drain and critical charge take priority even with a charger attached. No system battery makes reserve inapplicable. |
| `sleep.availability` | Suspend capability, scheduling and application requests. |
| `wake.availability` | Observed magic-packet configuration. Delivery is untested. |
| `thermal.pressure` | The most urgent measured CPU, firmware or GPU signal. Temperature alone cannot establish pressure. |
| `memory.pressure` | Available DRAM using the existing 72%, 85% and 94% utilization bands. Unmeasured headroom is unknown. |
| `graphics.memory` | Measured VRAM, capacity only, shared memory or unknown. A pool does not prove acceleration support. |

`power.readiness` reduces the relevant findings into one workload verdict and names the conditions behind it in `workload_conditions`. `suitable` uses the same interpretation for fresh verified observations, including the job-specific thermal scope. Its candidate JSON includes memory pressure and power findings. It checks the job's actual memory requirement. A high utilization percentage by itself does not exclude a small job. Sleep and wake findings do not veto workloads. Compare results from the same period because each query is a fresh observation.

### Compare power capabilities by OS

```sh
s2 lan/all power.coverage select os,capability,state,backend
s2 lan/all power.coverage where state=partial select os,capability,reason
s2 lan/all power.thermal select component,temperature_c,headroom_c,state
s2 power.batteries
s2 lan/all power.telemetry select source,battery_present,battery_count,battery_state,battery_percent,battery_health_percent,time_remaining_minutes
```

`power.coverage` asks the active adapter what it can observe now. `available` means evidence exists, even if the setting itself is disabled. `partial` means a temperature lacks a paired limit. `unavailable` means the probe returned no usable evidence. Only an explicit negative inventory returns `absent`, making the dependent battery fields `not_applicable`. These states describe the individual machine, drivers and permissions. They do not imply every machine running that OS has the same capabilities.

| Platform | Temperature probes | Battery probes |
| --- | --- | --- |
| Linux | hwmon CPU, GPU and firmware channels, optional NVIDIA temperature and active slowdown flags | System power supplies in sysfs, excluding device batteries |
| Windows | WDDM GPU performance data and driver limits | System power status and battery class device queries |
| FreeBSD | CPU and ACPI zone sysctls | ACPI summary and per-slot acpiconf measurements |

`power.batteries` gives one anonymous row per system pack where enumeration works. Slot IDs are local to the observation. Charge, health, Wh, voltage, W, temperature, cycles and estimates are optional. Per-pack health compares full and design capacity. Multiple packs use total energy divided by total full capacity, with no averaging of percentages. Missing energy, mixed flow directions or a missing rate can prevent a combined estimate. The OS may still supply its own estimate. A confirmed empty inventory returns zero rows. If inventory cannot be read, use `power.coverage` and the aggregate `power.telemetry` instead.

### Check power readiness

```sh
s2 power.readiness
s2 lan/all power.readiness select sleep,wake,workload,unclean_recent,reboot_required
s2 lan/all power.readiness where workload=hold select workload_reason
s2 lan/all power.readiness where wake=configured select wol_enabled_nics
```

S² returns one advisory row per responding host. Each decision has a matching reason, supporting counts and a shared observation timestamp. The query uses the current power status, suspend availability, inhibitors and up to 16 boot and shutdown records. It sends no wake packets and starts no ongoing sampling. The read ceiling respects all underlying power inputs. Run through the local daemon for a service-level view, particularly on Windows where reading power requests requires elevation.

| Field | Interpretation |
| --- | --- |
| `sleep` | `ready` means suspend is offered and no explicit blocker, delay or idle request was observed. `delayed` allows cleanup. `requested` concerns automatic idle sleep. `blocked` is a direct sleep block. `review` covers conditional locks. `pending` means an action is already scheduled. `unavailable` means the OS declined suspend. `unknown` indicates missing evidence. Key handlers and shutdown locks alone do not veto a direct suspend request. |
| `wake` | `configured` requires at least one adapter reporting magic-packet wake enabled. `unsupported` requires every observed adapter to report no support. `disabled` means no enabled adapter and no unresolved settings. `unknown` covers missing adapters, tools or permissions. On Linux, the optional ethtool utility can supply this evidence. Firmware, power state and network delivery still need an end-to-end check. |
| `workload` | `hold` for a pending power action or two or more interrupted sessions among the last three. `review` for one interruption, a reboot requirement, battery operation or a battery with uncertain supply. Otherwise `unknown` when status is unavailable, fewer than two sessions are assessable or session endings lack evidence. `clear` means no warning under these rules. Job-specific resource requirements are evaluated separately. |

The three-session window counts completed sessions, excluding the current boot. Linux marks the earlier boot when a session ended uncleanly. Windows can report a previous interruption during the next startup. Shutdown requests alone never count as a recorded shutdown. The `unclean_total` count covers explicit markers in the returned history window. It may include older interruptions outside `unclean_recent`. A null count signals a missing observation. No readiness value authorizes a power action or changes scheduling.

### Inspect sleep inhibitors and shutdown history

```sh
s2 lan/all power.inhibitors
s2 power.inhibitors where scope=sleep select holder,effect
s2 lan/all power.history take 5
s2 power.history where evidence=session_ended_uncleanly
```

These are read-only snapshots. No power transition or continuous recorder is started. Compare the returned host list against your expected inventory and inspect failures before interpreting empty results.

| Platform | Inhibitors | History |
| --- | --- | --- |
| Linux | One login1 row per action in each lock. A `delay` allows cleanup. A `block` can prevent the action. A `block-weak` depends on the caller. A `handle-*` entry hands off management of a button or lid. | Up to 16 recent system records from `last`. The `session_ended_uncleanly` flag comes from an explicit crash marker. Its timestamp is the start of the affected session. If system records cannot be read, only the current boot is shown from `/proc/stat`. |
| Windows | Recognized `powercfg /requests` categories, usually requiring elevation. An idle sleep request concerns automatic sleep. Other requests may affect the display, execution or away mode. Localized or unrecognized output can be unavailable. | Up to 16 System log records. Kernel-General 12 and 13 mark boot and shutdown initiation. User32 1074 records a request. Kernel-Power 41 reports a previous unclean shutdown at the following boot. |
| FreeBSD | No equivalent inhibitor backend is implemented. The collection returns capability unavailable. | Up to 16 boot and shutdown records from `last`, in UTC with minute precision. |

One restart can produce multiple records. A shutdown request alone does not establish that the host powered off. A missing record can reflect log retention or an unsupported source. These records cannot determine the cause of a power loss. The inhibitor holder is a recognized service label or a generic class. Application-provided explanations, paths, user IDs, process IDs and shutdown comments are omitted.

## 14. Explainable fleet workload recommendations and global fleet queries

After checking resource requirements, `suitable` ranks candidates by the workload verdict in `power.readiness`. It prefers `clear`, then `review`, then `unknown`. A `hold` excludes an otherwise qualified machine. Within each group, thermal caution ranks behind ordinary or missing readings, then profile-specific resources break ties. A critical battery signal or at most 5% charge while draining puts the host on hold.

`suitable` considers CPU and firmware zones for every job and includes GPU readings for GPU profiles. The candidate shows the most urgent relevant observation. A critical reading or explicit active thermal slowdown marks an otherwise qualified machine busy. A sensor at or within 10 °C of its first reported upper limit is warm. A reading without a limit is observational unless the device signals active throttling. Missing thermal evidence has no ranking penalty. Readings are snapshots and cannot predict sustained performance. Sleep delays and remote wake settings do not affect placement.

The optional `candidates[].power` field contains the workload verdict, reason and observation time. A dash in the Power column means no current verdict was available. Older peers, denied reads and stale observations can still qualify on hardware in the last group, with the `power_unknown` reason. A conclusive hardware mismatch keeps its original explanation. The report respects the local readiness read ceiling and starts no jobs.

### Check whether a job fits the available time

```sh
s2 lan/all suitable build duration=5m
s2 lan/all suitable build duration=2h
s2 lan/all suitable inference vram=12GiB duration=8h
s2 suitable encoding duration=90m --json
```

`duration` is the expected wall time for a job starting now. Use positive whole seconds or an integer followed by `s`, `m`, `h` or `d`. For example, `duration=2h max_age=30s` evaluates a two-hour job using evidence up to 30 seconds old. Leave duration blank for the original ranking.

For a timed request, inspect `spec.duration_secs` and the per-host `window`. Resource checks and recent stability still apply separately. A hardware mismatch keeps its original explanation even when a power constraint also exists.

| Window status | Interpretation |
| --- | --- |
| `no_known_limit` | The OS reports external power or no system battery. This cannot guarantee continued power. |
| `estimated_fit` | At current draw, battery runtime exceeds the requested duration after accounting for evidence age. A heavier job may drain it faster. |
| `insufficient` | The battery estimate runs out before or at completion. The host is excluded. |
| `interrupted` | A scheduled S² power action falls before or at completion. The host is excluded. |
| `unknown` | The necessary evidence is unavailable, incomplete or stale. The host is unranked for a timed job. |

A scheduled action after completion changes a schedule-only hold to review when the source explicitly confirms that no other hold applies. Repeated unclean shutdowns still block placement. A pending reboot without a deadline remains a warning. The check only sees schedules reported by S². It neither reserves power nor prevents sleep.

Find out which verified machine can run a workload, and why. Suitability checks are read-only and enforce per-device VRAM capacity (two 8 GiB GPUs never satisfy a single-device 12 GiB requirement), GPU measurement scopes (missing DRM/DXGI usage never implies 100% free, and NVIDIA driver reservations are preserved), evidence freshness limits, and unrelated health warnings:

```bash
# Fleet-wide read-only workload placement (`inference`, `encoding`, `build`)
s2 lan/all suitable inference vram=12GiB ram=16GiB
s2 lan/all suitable encoding vram=4GiB ram=8GiB
s2 lan/all suitable build cores=4 ram=8GiB disk=20GiB

# Standalone single-host suitability check (works without Koi)
s2 suitable inference vram=8GiB ram=16GiB

# Versioned structured global fleet query (merges, sorts, and caps across peers)
s2 lan/all global memory where medium=dram orderby available_mb desc take 8

# HTTP endpoint (also exposed through the 2-tool MCP `s2_exec`)
curl -s "http://localhost:7722/api/v1/s2?c=lan/all%20suitable%20inference%20vram=12GiB%20ram=16GiB"
```

### Merge fleet groups before ranking

```sh
s2 lan cards select id,caps,storage_buses
s2 fleet/all global processes groupby name aggregate count orderby count desc take 10
```

`MachineCard.caps` and `storage_buses` are queryable `Vec<String>` columns
and remain JSON arrays in v1. The second query adds counts for the same
process name across responding peers before ranking the ten largest totals.
Check peer failures before interpreting a total as fleet-wide.

Global `group_by` supports `count`, `sum`, `min` and `max`. S² refuses to
merge a peer response at the 5,000-group limit, even exactly 5,000, because
that result may be truncated. Narrow the filter and retry. A global `avg`
would require the contributing counts. Request sums and counts over the
same population or keep the default per-host scope. Global mode also rejects
`page`, `cursor`, `distinct`, `per_group` and `having`. Supply `orderby`
when using `skip`.

## 15. Text-mode virtual consoles (`system.console`, `watch console.screen`, and Web ANSI viewer)

On Linux hosts, S² reads `/dev/vcsa*` (dimensions, cursor, 16-color VGA attributes) zipped with `/dev/vcsu*` (full UTF-32 Unicode) in pure Rust with no external dependencies. Windows omits `system.console` and FreeBSD `vt(4)` reports `Unsupported`.

```bash
# Discover virtual consoles (`tty1..ttyN`), active VT, Unicode support, and readability
s2 console.inventory
s2 console.inventory where active=true

# Read the active virtual console or a specific VT (requires `tty` group; see `s2 setup --check --category privileges`)
s2 console.screen
s2 console/tty1.screen

# Negotiate plain text, 16-color ANSI SGR, or pure-Rust 5x7 bitmap PNG output
s2 console.screen as text/plain
s2 console.screen as text/x-ansi
s2 console.screen as image/png --out tty1.png

# Stream incremental changed-line diffs (0% idle load when unsubscribed)
s2 watch console.screen
s2 watch console/tty1.screen

# HTTP & SSE equivalents (local-only by default unless widened to `mesh` via `/api/v1/policy`)
curl -s -H "Accept: text/plain" "http://localhost:7722/api/v1/s2?c=console.screen&format=raw"
curl -s "http://localhost:7722/api/v1/s2?c=console.screen&mime=image/png&format=raw" --output tty1.png
curl -N -H "Accept: text/event-stream" "http://localhost:7722/api/v1/s2?c=watch%20console.screen"
```

In the Web Console (`http://localhost:7722/`), 16-color ANSI consoles appear in three places:
- Live tab: live stream tile (`system.console`) with a VT picker, Start/Stop SSE, Snapshot, Copy, and PNG export.
- Cards view: per-host Console lens (local and remote peers) and the Fleet Control Plane Wall (`GET /api/v1/tile/{target}`).
- Workbench: `console` and `console.inventory` presets and live `watch console.screen` terminal rendering.

## 16. Virtual display readiness (`system.display.virtual`) and Fleet Control Plane Wall

```bash
# Passive 0%-idle virtual display & DRM DPMS status check (Linux headless runtimes / Windows WDDM IDD)
s2 get display.virtual

# Read-only Fleet Control Plane Wall tile for local host or any discovered peer
# Automatically selects Pixel Preview -> Live Console -> Honest Telemetry Fallback
curl -s http://localhost:7722/api/v1/tile/this
```

## 17. Cross-OS host renaming (`get/set system.name`)

Read or rename a host using strict RFC-1123 validation (`1..=63` ASCII `[A-Za-z0-9-]`), always previewable with `--dry-run` (alias: `hostname`):

```bash
# Read current host name
s2 get system.name
s2 hostname

# Preview OS-native rename plan without modifying state
# - Linux systemd : hostnamectl set-hostname <name>
# - Linux OpenRC  : /etc/hostname + hostname -F /etc/hostname
# - Linux runit   : /etc/hostname + hostname <name>
# - Linux NixOS   : declarative networking.hostName snippet (never silently mutated)
# - FreeBSD       : hostname <name> && sysrc hostname="<name>"
# - Windows       : SetComputerNameExW(ComputerNamePhysicalDnsHostname) + reboot notice
s2 set system.name fleet-node-01 --dry-run
```
