# S² 5-minute quickstart

Build `s2` from source and walk through host triage, unquoted queries, dry-run service planning, NDJSON streams, the Web Console, and MCP in five minutes.

## Prerequisites and build

Use Rust 1.92 or newer on Windows, Linux or FreeBSD. Cargo fetches the
pinned LinqR and `koi-wire` revisions automatically. A sibling checkout is useful for
[local LinqR development](../CONTRIBUTING.md#local-linqr-development).

```bash
git clone https://github.com/sylin-org/s2.git
cd s2

# Install `s2` into ~/.s2/bin and add it to your persistent PATH (builds release binary automatically)
# Windows (PowerShell):
.\scripts\install.ps1
# Linux / FreeBSD (POSIX /bin/sh):
./scripts/install.sh

# Optional: start the local web server (127.0.0.1:7722) and open the Web Console
s2 launch
```

To build without installing, run `cargo build --release -p s2-cli` and invoke `./target/release/s2` or `.\target\release\s2.exe`. Run `cargo test --workspace -- --test-threads=1` to verify all tests (`--test-threads=1` avoids Windows AMD AMF concurrency crashes).

## Minute 1: your first 60 seconds

Start here. You can run these checks without a server.

```bash
s2
s2 help
s2 doctor
s2 batteries
s2 thermals orderby temperature_c desc take 5
s2 conditions where severity=warning
s2 diagnostics select category,metric take 10
s2 packages take 5
s2 updates count
s2 suggestions --json
s2 describe
s2 describe devices

# Find a command by describing what you need
s2 ask "how much gpu vram is free"

# Check the firewall, permissions and available services
s2 setup --check
```

Example output from `s2 ask "how much gpu vram is free"`:

```text
ASK: "how much gpu vram is free" (target: this, cold/inert: true)

#1 [1.00] memory | auth: ok
  intent : Query dedicated GPU VRAM capacity and available video memory
  cli    : s2 memory where medium=vram
  web    : GET /api/v1/s2?c=memory%20where%20medium=vram
  schema : s2 describe memory
```

> `s2 --help`, `s2 describe`, `s2 describe <domain>`, and `s2 ask "..."` read compiled-in schema metadata and passive host capabilities without polling hardware or waking devices.

> Local host scope (`this`) is implied when omitted: `s2 services ...` and `s2 this services ...` are equivalent, and `s2` gives the same summary as `s2 this`. Use `lan ...`, `lan/<host> ...`, `fleet/...`, or `lan/all ...` for LAN peers.

## Minute 2: shell-native LINQ without quotes

The query grammar uses word operators (`eq`/`=`, `ne`, `gt`, `ge`, `lt`, `le`, `in`, `contains`, `startswith`, `endswith`, `ieq`, `isnull`, `isnotnull`, `and`, `or`, `not`) and bare booleans, so you do not need quotes, pipes, `$`, `>`, or `{}`. Every command below runs the same way in `bash`, `zsh`, `fish`, `pwsh` 7, Windows `powershell.exe` 5.1, and `cmd.exe`:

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

### Deterministic JSON output

Pass `--json` (pretty JSON) or `--json --compact` (single-line JSON) anywhere in the command:

```bash
s2 doctor --json
s2 memory where medium=vram --json --compact
```

If you pass an invalid field or enum value (such as `status=running`), `s2` returns a self-correcting error listing the valid enum variants (`up | down | starting | stopping | paused`) and the schema command.

## Minute 3: safe dry-run service planning and blast radius

Services support five lifecycle verbs: `start`, `stop`, `restart`, `enable`, and `disable`. Preview changes with `--dry-run` first. It leaves system state untouched and returns a `MutationReceipt` with elevation requirements, transitive running-dependent blast radius, and equivalent native commands:

```bash
# Inspect the transitive blast radius of stopping a core OS service (Windows / Linux / FreeBSD)
s2 service RpcSs stop --dry-run
s2 service dbus stop --dry-run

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

## Minute 4: live streams, OS push events, screen capture, and binary wire outputs (`watch`, `get`, `as`)

Stream structural deltas, OS push events, audio FFT spectrums, or hardware-accelerated screen frames, and encode any query directly to CBOR or Protobuf v3 without `protoc`:

```bash
# Emit only live process changes (skip initial snapshot), sampling every 250ms, stop after 5 change events
s2 watch processes --changes-only every 250ms take 5

# Watch a single service for up to 10 seconds
s2 watch service Spooler within 10s

# Project only the fields your widget needs
s2 watch processes --changes-only every 500ms take 5 select id,name,working_set_mb

# Zero-polling OS push event bus (Bluetooth/USB audio hot-plug, theme switches, display changes)
s2 watch events where category=audio.device and (event=connect or event=disconnect)

# Still screen thumbnail (`width=320`) & per-monitor capture (`compression=lossy`)
s2 get screen.preview --out preview.png
s2 get screen.capture/mon-2 width=256 compression=lossy --out portrait.jpg

# Hardware-accelerated raw `multipart/x-mixed-replace` live screen stream
s2 watch screen.capture width=256 compression=lossy every 60hz as multipart/x-mixed-replace

# Demand-activated 512-pt pure-Rust audio FFT spectrum (0% idle CPU, re-attaches on disconnect)
s2 watch audio.spectrum bins=16 layout=stereo every 60hz

# Binary Protobuf v3 / CBOR outputs & live `.proto3` schema synthesis (no `protoc`)
s2 processes orderby working_set_mb desc take 5 as protobuf --out procs.pb
s2 describe processes as proto
s2 describe events as proto
```

Each NDJSON `watch` line is a self-contained JSON event (`snapshot`, `added`, `changed`, `removed`, or `heartbeat`):

```json
{"seq":1,"timestamp_ms":1797789794864,"domain":"processes","event":"changed","key":"5924","changed_fields":["private_mb","working_set_mb"],"row":{"exe_path":"","id":5924,"memory_share":0.0004,"name":"svchost.exe","parent_pid":1856,"private_mb":11,"status":"running","threads":17,"working_set_mb":24}}
```

Without `--changes-only` or `--no-initial`, initial matching `snapshot` rows are emitted first and count toward `take`.

## Minute 5: Web Console (`s2 launch`), policy control plane, HTTP/SSE, and MCP

### Start the optional HTTP server

`s2 serve` and `s2 launch` bind loopback `127.0.0.1:7722` by default and skip LAN mDNS advertising on loopback binds. Bind a non-loopback address (`--bind 0.0.0.0:7722`) only when you want LAN peers to reach this host.

```bash
# Start (or reuse) S² on 127.0.0.1:7722 and open the Web Console in your browser
s2 launch

# Or run in the foreground with explicit options
s2 serve --port 7722
# Read-only telemetry mode (blocks live mutations, allows --dry-run):
# s2 serve --port 7722 --read-only
# Bind to LAN while disabling mDNS or optional Koi integration:
# s2 serve --bind 0.0.0.0:7722 --no-mdns --no-koi
```

Open the [local Web Console](http://127.0.0.1:7722/) on the machine running S².

- Live streams Audio Output, Audio Input / Mic, Host Metrics, Live OS Events, Screen Preview (`<canvas>` `createImageBitmap`), and Linux Console (`system.console`).
- Settings > Policy adjusts the persistent 4-ring exposure matrix (`off < local < mesh < lan` across `read`, `stream`, `write`, and `run`, stored in `~/.s2/policy.json`).
- Settings > Daemon & safety displays the live `linqr-codec` grammar manifest (41 registered entities, filtered by caller permissions), prepared-plan cache hit rate, and detected hardware display encoders (`/api/v1/codec`).

From `curl` or an agent, `GET http://127.0.0.1:7722/` returns the JSON discovery manifest, and all commands route through `/api/v1/s2`:

```bash
curl -s http://127.0.0.1:7722/
curl -s "http://127.0.0.1:7722/api/v1/s2?c=this"
curl -s "http://127.0.0.1:7722/api/v1/s2?c=explain%20s2"
curl -s http://127.0.0.1:7722/api/v1/codec
curl -s http://127.0.0.1:7722/api/v1/proto/events
curl -s http://127.0.0.1:7722/api/v1/policy
curl -s "http://127.0.0.1:7722/api/v1/s2?c=devices%20where%20bus.bottlenecked"
curl -s -N "http://127.0.0.1:7722/api/v1/s2?c=watch%20processes%20--changes-only%20every%20250ms%20take%203"
```

### Start the server automatically

Close any existing server on the same port before you apply the plan.

```sh
s2 install --user --read-only
s2 install --user --read-only --apply
s2 logs --tail 20
s2 uninstall --user
```

Add `--apply` to the last command to remove startup. See [machine scope and log settings](HOWTO.md#automatic-startup-and-server-logs).
To record anomalies, [enable history](HOWTO.md#embedding-options-and-history)
and run `s2 serve --history ./observations.db`. In a second terminal, run
`s2 history --since 24h --db ./observations.db --json`.

### Optional Koi mesh triage and trust filtering

S² looks for Koi at `KOI_URL` (default `http://127.0.0.1:5641`). Use `KOI_DISABLED=1` to skip it or `KOI_TOKEN_FILE` to supply the path to a private local API token. See [companion settings](HOWTO.md#koi-companion-settings) for PowerShell and shell examples.

```sh
s2 lan cards where trust=verified
s2 lan/all metrics --json
s2 explain s2
s2 explain 7722
s2 explain https://api.example.test --json
```

Read the network steps first, then check the local listener, service exit code,
process and host conditions. With Koi offline, the trace uses local evidence.

For a verified remote call, run the elevated S² service on each joined machine. The pure-Rust `koi-wire` client opens a `KOI/2` connection through local Koi, which proves both machine identities. In the local console, choose **Live via Koi**. If a verified machine is missing from the results, [check its member route](HOWTO.md#check-a-member-route).

### Connect an MCP client (stdio or Streamable HTTP, 2 tools, under 250 tokens)

```bash
# Local stdio JSON-RPC 2.0 transport (recommended: pass --read-only for safe inspection + dry-runs)
s2 mcp --read-only
```

For Streamable HTTP, use `POST /mcp` on `s2 serve`. A published Koi HTTPS URL such as `https://s2.<machine>.<suffix>/mcp` carries `lan` permissions. The server’s `--read-only` flag applies on both paths.

```bash
curl -s -X POST http://127.0.0.1:7722/mcp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

Both `s2 mcp` and `POST /mcp` expose two tools:
1. `s2_discover` runs cold, zero-I/O `help`, `describe` (overview or single domain), and `ask`.
2. `s2_exec` runs any Shell-Native LINQ `cmd` string or structured `domain` plus `wire_query` or `point_key` lookup.

## Next steps

See [docs/HOWTO.md](HOWTO.md) for recipes covering hardware bottleneck triage, service safety audits, OS controls and clipboard negotiation, 60 Hz screen capture and audio FFT streaming, OS push events, 4-ring exposure policies, `/api/v1/s2` HTTP/`WireQuery` examples, MCP client configs, and embedding S² as a Rust library. See [docs/CODEC.md](CODEC.md) for the `linqr-codec` bootloader and binary wire formats, and [SECURITY.md](../SECURITY.md) for the threat model and trust-ring rules.
