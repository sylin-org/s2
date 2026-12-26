# S² (Semantic Substrate)

S² inspects, controls and streams system resources on Windows, Linux and FreeBSD.
Run `s2` for a single query or start the optional web console with `s2 launch`.
The CLI, HTTP API and MCP tools share a Rust engine built on [LinqR](https://github.com/sylin-org/LinqR).

**Explore the namespace** with `s2 capability.inventory`. Try `s2 playback.volume`, `s2 recording.inventory`, `s2 battery.present` and `s2 power select source,battery.charge,external.online`. [Read the resource guide](docs/namespaces/USAGE.md).

[![S²:Prelude](https://img.shields.io/badge/Release-S%C2%B2%3APrelude%20(pre--1.0)-indigo.svg)](VISION.md#prelude)
[![Rust 2024](https://img.shields.io/badge/Rust-Edition%202024%20(1.92%2B)-orange.svg)](Cargo.toml)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20Linux%20%7C%20FreeBSD-blue.svg)](#workspace-architecture)
[![Memory Safety](https://img.shields.io/badge/Safety-%23!%5Bforbid(unsafe__code)%5D%20core-brightgreen.svg)](#workspace-architecture)
[![Interfaces](https://img.shields.io/badge/Interfaces-CLI%20%7C%20HTTP%2FSSE%20%7C%202--Tool%20MCP-purple.svg)](#cli-http-and-mcp-interfaces)
[![License](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-lightgrey.svg)](Cargo.toml)

## Quick start

S² is currently in [S²:Prelude](VISION.md#prelude) (all releases before `1.0.0`); everyday CLI, HTTP, and MCP workflows are the working baseline, and APIs can evolve cleanly before `1.0.0`.

Install Rust 1.92 or newer. Cargo fetches `linqr` (`0.3.0`) and `koi-wire` (`2.2.0`) from crates.io on the first build.
You only need the S² repository.

For [Koi 2.1](#koi-mesh-integration-optional), set `KOI_URL` if the local API uses a custom address and `KOI_TOKEN_FILE` if it requires a token. Set `KOI_DISABLED=1` to run without Koi.

```sh
git clone https://github.com/sylin-org/s2.git
cd s2
cargo build --locked
cargo run --locked -p s2-cli -- describe processes
```

To install `s2` on your PATH, run `.\scripts\install.ps1` on Windows or
`./scripts/install.sh` on Linux or FreeBSD. For changes spanning both repositories,
see [local LinqR development](CONTRIBUTING.md#local-linqr-development).

The [CI workflow](.github/workflows/ci.yml) checks changes on pushes and pull requests.
A `v*` tag triggers the [release workflow](.github/workflows/release.yml), which publishes
x86_64 binaries for Windows, Linux musl and FreeBSD with `SHA256SUMS.txt`.
You can also [build for 32-bit Linux](CONTINUATION.md#release-builds) locally.

Try these commands after installation.

```bash
s2                                             # see how this machine is doing
s2 help                                        # choose a task
s2 batteries
s2 thermals orderby temperature_c desc take 3
s2 conditions where severity=warning --json
s2 packages take 5
s2 updates count
s2 suggestions
s2 diagnostics take 5
s2 explain 7722                                # find a listener and its owner
s2 doctor                                      # compiled health and hardware bottleneck audit
s2 describe devices                            # available fields and values
s2 ask "how much gpu vram is free"             # find a command by describing your goal
s2 setup --check                               # read-only firewall, privilege, and readiness audit
s2 service Spooler restart --dry-run           # transitive blast-radius plan without mutating state
s2 launch                                      # optional: start local web console on localhost:7722
```

> Local host scope (`this`) is implied when omitted: `s2 services ...` and `s2 this services ...` are equivalent, and `s2` gives the same summary as `s2 this`. Use `lan ...`, `lan/<host> ...`, `fleet/...`, or `lan/all ...` for fleet queries.

## Query live rows

The Windows, Linux and FreeBSD adapters expose the same query grammar.
Use `groupby` for totals, `per_group` to keep the original rows, and
`having` to keep parents with a matching child.

```sh
s2 processes groupby status aggregate count
s2 processes per_group status orderby working_set_mb desc take 1
s2 processes having sockets where state=listen
s2 services orderby id take 10 page --json
s2 watch events window 10m at_least 3
s2 watch metrics where current_value gt 80 for 10s
```

A `query_page` response includes `has_more` and a continuation cursor.
For fleet totals, `s2 fleet/all global processes groupby name aggregate count`
merges matching groups across responding peers. See the [query recipes](docs/HOWTO.md)
for paging, join limits and the conditions that stop a global merge.

Watches for services, processes, sockets and [typed system inventories](docs/HOWTO.md#watch-a-typed-inventory)
share a LinqR `Router<T>` when the source and cadence match. The first subscriber
starts sampling and the last disconnect stops it. Each caller gets a separate
[permit and view of sensitive columns](SECURITY.md#query-access-and-discovery).

## For AI agents (CLI and MCP)

`s2 mcp` and `POST /mcp` both use the [engine's MCP dispatcher](crates/s2-engine/src/mcp.rs).
Call `tools/list` to see what the current session allows. Use `s2_discover` in
`describe` mode to get the permitted `wire_tool` schema before calling `s2_exec`.
The same [discovery rules](docs/CODEC.md#caller-scoped-discovery) cover all 41 registered codec entities.

| Mode | When to use it | Safety flags |
| :--- | :--- | :--- |
| CLI (`s2 ...`) | Agents with shell access | Preview a mutation with `--dry-run`. |
| Stdio MCP (`s2 mcp --read-only`) | Claude Desktop, Cursor, Windsurf, or sandboxed local agents | `--read-only` blocks live mutations (allows `--dry-run`) and sets `readOnlyHint: true`; `--posture local_only` tightens local rules |
| Streamable HTTP MCP (`POST /mcp`) | Local agents via `s2 serve --read-only` or LAN callers via Koi HTTPS | Enforces `--read-only`, `--locked`, `CapabilityPolicy`, and `Host`/`Origin` validation |

Add S² to Claude Code in read-only mode:

```bash
claude mcp add s2 -- s2 mcp --read-only
```

Or add it to Claude Desktop / Cursor (`mcpServers`):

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

See [docs/HOWTO.md Section 5](docs/HOWTO.md#5-wiring-s2-mcp-into-ai-coding-and-ops-agents) for caller-scoped discovery, example `tools/call` responses, error envelopes, and an Ollama/OpenAI Python loop.

## Sample output

Sanitized outputs from unprivileged `s2` invocations (no background daemon, no PowerShell/CIM subprocesses).

### Windows workstation (`s2 this` and `--dry-run` blast radius)

```text
HOST TRIAGE: example-host (this)
  os           : Windows 11 Pro 26H2 (build 26300.10251, x86_64)
  cpu          : 12th Gen Intel(R) Core(TM) i7-12700KF (12c/20t) | load: 12.6%
  uptime       : 15h 47m 41s
  caller       : example-user (standard)
  dram         : 20.4 GiB / 63.8 GiB (31.9% used, 43.4 GiB free)
  gpu / vram   : AMD Radeon RX 7900 XTX | 3.8 GiB / 23.9 GiB (15.9% used, 20.1 GiB free)
  storage      : 4 volume(s) | 1.89 TB / 2.75 TB (68.7% used, 880.0 GB free)
  services     : 130/299 up
  processes    : 361 active
  sockets      : 54 listening (30 wildcard)
  capabilities : dxgi_vram, pdh_gpu_memory, win32_scm, win32_scm_notify, setupapi_cfgmgr32, iphelper_sockets, nt_process_info, ntfs_vss
  health       : ATTENTION (3 anomalies)
    [WARNING] [DEVICE_DRIVER_HEALTHY] devices/bt-10
      summary: Device `Intel(R) Wireless Bluetooth(R)` has degraded driver binding (Win32 problem_code=31: CM_PROB_FAILED_ADD: Windows cannot load the drivers required for this device)
      inspect: s2 device bt-10
    [WARNING] [DEVICE_LINK_FULL_SPEED] devices/net-0
      summary: Device `Realtek Gaming 2.5GbE Family Controller` on pcie negotiated 1000 Mbps below rated 2500 Mbps [1000 / 2500 Mbps]
      inspect: s2 devices where bus.bottlenecked
    [WARNING] [SERVICE_NOT_CRASHED] services/MapsBroker
      summary: Autostart service `MapsBroker` (Downloaded Maps Manager) is down with non-zero exit_code=50 (The request is not supported.)
      inspect: s2 service MapsBroker
```

Previewing a service stop computes the transitive running-dependent blast radius, privilege check, and equivalent native command:

```text
$ s2 service RpcSs stop --dry-run
MUTATION RECEIPT: services/RpcSs stop [DRY-RUN]
  outcome       : planned_dry_run (converged: false)
  transition    : up -> up (expected: down)
  backend       : windows/win32-scm | elevation_required: true | elapsed: 0ms
  blast_radius  : 83 running dependent services [AppXSvc, Appinfo, Audiosrv, BFE, BTAGService, BrokerInfrastructure, BthAvctpSvc, CDPSvc, CoreMessagingRegistrar, ... (+74 more)]
  native_action : sc.exe stop RpcSs
  inspect       : sc.exe qc RpcSs
```

### Linux and FreeBSD hosts (`s2 storage`, `s2 doctor`, `s2 service ... --dry-run`)

On Linux and FreeBSD, S² deduplicates Btrfs subvolumes and ZFS datasets so capacity is never inflated, traverses LVM/LUKS `dm-*` slaves to expose the physical NVMe/SATA bus, subtracts reclaimable ZFS ARC from FreeBSD wired memory, and calculates service blast radius across `systemd`, `OpenRC`, `runit`, and FreeBSD `rc.d`:

```text
# Linux (Btrfs 7-subvolume root deduplicated into 1 volume, static musl binary)
$ s2 storage select id,mount,label,filesystem,bus,available_mb,total_mb
id    mount  label                       filesystem  bus   available_mb  total_mb
root  /      SSD 480GB (btrfs: 7 subvols) btrfs      sata  312400        461824

# Void Linux (runit): unprivileged /proc service tracing + transitive blast radius
$ s2 service dbus stop --dry-run
MUTATION RECEIPT: services/dbus stop [DRY-RUN]
  outcome       : planned_dry_run (converged: false)
  backend       : linux/runit | elevation_required: true
  blast_radius  : 2 running dependent services [NetworkManager, lightdm]
  native_action : sv stop dbus

# FreeBSD 15.2 (ZFS 12-dataset pool deduplicated + reclaimable ARC accounted)
$ s2 doctor
DOCTOR AUDIT: example-bsd
  health  : OK (0 anomalies)
  checked : 214 entities across memory, storage, devices, sockets, services
```

## CLI, HTTP, and MCP interfaces

Every query, policy audit, dry-run plan, and reactive watch runs through the same `S2Engine` core.

| Interface | Entrypoint | Surface |
| :--- | :--- | :--- |
| CLI | `s2 ...` | Unquoted Shell-Native LINQ (`where`, `having`, `orderby`, `skip`, `take`, `select`, `count`, `exists`, `also`, `then`). Add `--json` or `--compact` for JSON or single-line NDJSON streams, or `as cbor\|protobuf\|proto\|mjpeg\|mp4\|wav` for binary outputs. |
| HTTP / Web / SSE | `s2 serve` / `s2 launch` (default `localhost:7722`) | Content-negotiated `GET /` serves the embedded zero-CDN Web Console (Cards, Live, Workbench, Connect, Ask, Settings, About) to browsers (`Accept: text/html`) and a JSON discovery manifest to `curl` and agents. Single-flow API: `GET\|POST /api/v1/s2` (queries, mutations, SSE, `multipart/x-mixed-replace`, CBOR, Protobuf, and structured `wire_query`), `GET\|PUT /api/v1/policy`, `GET /api/v1/tile/{target}`, `GET /api/v1/koi`, `GET /api/v1/codec`, `GET /api/v1/proto/{entity}`, and `POST /mcp`. |
| MCP (stdio and HTTP) | `s2 mcp [--read-only]` / `POST /mcp` | JSON-RPC 2.0 server exposing `s2_discover` and `s2_exec` with `readOnlyHint`/`destructiveHint` annotations. |

## OS and desktop controls, live media, and OS events

Beyond core telemetry, S² exposes OS and desktop controls via hierarchical dot-and-slash paths (`get`, `set`, `run`, `capabilities`):

| Namespace | Short alias | Native capabilities |
| :--- | :--- | :--- |
| `system.audio` | `audio` | Volume, mute, playback/recording devices (`playback.inventory`, `recording.inventory`), default switching, and 512-point pure-Rust FFT spectrum (`watch playback.spectrum`) via WASAPI, PipeWire/PulseAudio, or FreeBSD OSS (`/dev/sndstat`, `mixer`). |
| `system.appearance` | `appearance` | Dark/Light theme, wallpaper, and colors across Windows, GNOME, KDE Plasma 6, COSMIC, Hyprland, wlroots/Sway, X11, and TTY fallback. |
| `system.clock` | `clock`, `time` | System time, timezone, and NTP sync (`s2 run clock.sync --dry-run`). |
| `system.clipboard` | `clipboard`, `clip` | MIME-agnostic text and binary clipboard (`s2 get clipboard.content image/png --out shot.png`, HTTP `Accept:` / `Content-Type:` negotiation). |
| `system.display` | `display`, `screen` | Monitor topology (`display.monitors`), 320px thumbnails (`screen.preview`), and scaled/per-monitor capture (`screen.capture/<id>`) using DXGI + GPU `VideoProcessorBlt` on Windows (up to 60 Hz) and native Linux sub-adapters (GNOME pure-Rust D-Bus `xdg-desktop-portal`, KDE `kscreen-doctor`/`spectacle`, COSMIC `cosmic-randr`/`cosmic-screenshot`, Hyprland, wlroots/`grim`, X11). |
| `system.console` | `console` | Live Linux text-mode virtual consoles (`/dev/vcsa*` + `/dev/vcsu*` UTF-32/VGA) as plain text, 16-color ANSI, PNG, or live SSE diffs. |
| `system.packages` / `system.update` | `packages`, `update` | Cross-OS package inventory and updates (`apt`, `pacman`, `apk`, `xbps`, `rpm-ostree`, `flatpak`, `nix`, `fwupdmgr`, FreeBSD `pkg`/`freebsd-update`, Windows registry/`winget`/Windows Update). |
| `system.power` / `system.name` | `power`, `hostname` | Reboot/shutdown with delay, Wake-on-LAN (`power.wake`), and RFC-1123 cross-OS host renaming (`set system.name <name> --dry-run`). |
| `system.events` | `events` | Zero-polling OS push events (`IMMNotificationClient`, `RegNotifyChangeKeyValue`, `pactl subscribe`) filterable with LinqR. |

All capture, audio FFT, media pipelines (`as mjpeg`, `as mp4`, `as wav`), and event monitors are demand-activated and return to 0% idle CPU when no subscriber is connected. See [docs/CODEC.md](docs/CODEC.md) for the compression ladder, binary wire formats, and 4K/60 Hz streaming numbers, and [docs/HOWTO.md](docs/HOWTO.md) for recipes.

## Koi mesh integration (optional)

S² runs on its own. If you use [Koi](https://github.com/sylin-org/koi) 2.1, the same three settings work across companion apps.

| Setting | When to use it |
| --- | --- |
| `KOI_URL` | Set the local daemon’s HTTP base URL. The default is `http://127.0.0.1:5641`. |
| `KOI_DISABLED=1` | Skip Koi and keep standalone commands, the web console and mDNS available. |
| `KOI_TOKEN_FILE` | Point to a private API bearer file if the local daemon requires authentication. S² sends it only to a literal loopback address. |

For legacy deployments, `S2_KOI_URL` is the fallback URL and `S2_NO_KOI=1` still disables Koi. See [companion settings](docs/HOWTO.md#koi-companion-settings) for precedence and file permissions.

On joined machines with the elevated S² service running, try `s2 lan cards where trust=verified` followed by `s2 lan/all metrics --json`. In the [local console](http://127.0.0.1:7722/), choose **Live via Koi** on a verified card. Check which hosts replied and which failed or were skipped.

S² uses the pure-Rust `koi-wire` client for `KOI/2` member connections. Local Koi handles mutual machine authentication automatically. The receiving service applies its `mesh` policy. A failed member connection never falls back to ambient HTTP. No external HTTP client is required.

The ordinary HTTPS route published by `s2 serve` has `lan` permissions. The server also publishes `s2-web` and `s2-mcp` together and [restores them after a Koi restart](docs/findings/verified-fleet-routes.md#automatic-offer-recovery). Use `s2 explain s2` to compare route and readiness information with local sockets and processes.

## Run unattended

Run `s2 install --user --read-only` to preview automatic startup. Check the
executable, account and port before adding `--apply`. Use `--machine` for a
system-wide installation. Run `s2 logs --tail 20 --follow` to see server
events. The [startup guide](docs/HOWTO.md#automatic-startup-and-server-logs)
covers removal, log rotation and platform differences.

Use `s2 explain <target>` to trace a service, name, URL or port. When Koi
answers, the trace follows the route to the local listener, service and
process. Without Koi, local checks still work. Add `--json` for the ordered
steps and suggested checks.

For recorded anomalies, [build with history](docs/HOWTO.md#embedding-options-and-history),
run `s2 serve --history ./observations.db` and inspect `s2 history --db ./observations.db --since 24h`.
Default builds have no SQLite dependency.

## Security, footprint, and uninstall

Full threat model, trust-ring classification rules, and `policy.json` schema live in [SECURITY.md](SECURITY.md). Summary of defaults:

- Default bind is loopback only (`localhost:7722`). LAN mDNS advertising (`5353/udp`) is skipped automatically on loopback binds and starts only when you bind a non-loopback address (disable with `--no-mdns`).
- Default posture is `trusted_mesh` (`read=mesh, stream=mesh, write=local, run=local`), with strict `local`-only defaults for `system.display.capture`, `system.display.preview`, `system.display.virtual`, `system.console`, `system.file.read`, and `system.audio.devices.recording`, and `read=local, stream=off` for `system.clipboard`.
- Local callers can save `~/.s2/policy.json` with `PUT /api/v1/policy`. A malformed file at startup selects `local_only`. With `S2_POLICY_HOT_RELOAD=1`, a malformed edit keeps the last valid policy. Successful changes advance the codec policy epoch.
- The `linqr-tracing` query spans and completion events omit row payloads and filter literals. [Stored history has different privacy requirements](SECURITY.md#query-traces-and-stored-observations).
- HTTP endpoints enforce `Host` validation (DNS-rebinding protection) and `Origin` validation on `PUT`/`POST` routes (browser CSRF protection). Core telemetry reads obey `CapabilityPolicy`, and `--read-only` / `--locked` clamp mutations.
- The CLI exits after each one-shot query. Run `s2 setup --check` to inspect firewall ports (`7722/tcp`, `5353/udp`) and unprivileged vs elevated boundaries (`tty` group, `CAP_DAC_READ_SEARCH`, `sudo`/`doas`).
- To remove automatic startup, preview `s2 uninstall --user` or `s2 uninstall --machine` and repeat with `--apply`. To remove the binary, stop any remaining `s2 serve` process, delete `~/.s2/bin/s2` (or `s2.exe`) and `~/.s2/policy.json`, and remove the `~/.s2/bin` PATH entry added to your shell profile or Windows User PATH.

If you enabled history, decide whether to keep the sensitive `~/.s2/history.db` file when removing S².

### Optional enhancements

Run `s2 packages.suggestions` to see which missing helpers could improve this host. Compare media, acceleration, sensor, storage and power tools with `s2 lan/all packages.suggestions` or narrow the results with `where category=storage`. Use **Packages → Suggested** to preview and install selected items, or [review the command-line workflow](docs/HOWTO.md#optional-package-suggestions). Skipping suggestions leaves readiness unchanged. Use [power and hardware diagnostics](docs/HOWTO.md#read-power-and-hardware-diagnostics) to query the resulting observations with `s2 power.telemetry` and `s2 diagnostics`.

## Workspace architecture

S² is an 8-crate Rust 2024 workspace. `#![forbid(unsafe_code)]` is enforced everywhere except isolated Win32 FFI modules in `s2-adapter-windows`.

| Crate | Role | Safety and platform notes |
| :--- | :--- | :--- |
| [`crates/s2-spec`](crates/s2-spec) | Domain models, capability/console/package contracts, 4-ring `CapabilityPolicy`, compiled `#[rules]` policies, `DomainDescriptor` schemas, and receipts. | `#![forbid(unsafe_code)]`, platform-agnostic |
| [`crates/s2-engine`](crates/s2-engine) | `PlatformAdapter` trait, load-once `linqr-codec` `HotCodecCache`, Shell-Native LINQ parser, `then`/`also` batches, `AudioTapHub`, `DisplayCaptureHub`, `Fmp4Muxer`, `MediaPipelineHub`, `ask`, `doctor`, and `watch`. | `#![forbid(unsafe_code)]`, platform-agnostic |
| [`crates/s2-adapter-windows`](crates/s2-adapter-windows) | Win32, DXGI 1.4 + GPU `VideoProcessorBlt`, PDH GPU memory, WIC, WASAPI, Media Foundation H.264/AAC, SetupAPI/CfgMgr32, IP Helper, `NtQuerySystemInformation`, and Win32 SCM via `windows-rs`. | Windows, isolated FFI modules |
| [`crates/s2-adapter-linux`](crates/s2-adapter-linux) | `/proc`, `/sys`, DRM + `0x10de`-gated `nvidia-smi`, `systemd`/`OpenRC`/`runit`, PipeWire/PulseAudio, modular `desktop/` sub-adapters (GNOME D-Bus portal, KDE, COSMIC, Hyprland, wlroots, X11, headless), `/dev/vcsa*`+`/dev/vcsu*`, and `ffmpeg` media ladder. | `#![forbid(unsafe_code)]`, compiles on Linux and Windows |
| [`crates/s2-adapter-freebsd`](crates/s2-adapter-freebsd) | `sysctl`, reclaimable ZFS ARC, ZFS multi-dataset pool dedup + `geom`, `pciconf` + `ifconfig`, `rc.d` + `daemon(8)` child aggregation, `sockstat`, native OSS `/dev/sndstat` + `mixer`, and `pkg`/`freebsd-update`. | `#![forbid(unsafe_code)]`, zero third-party deps |
| [`crates/s2-fleet`](crates/s2-fleet) | LAN mDNS (`_s2._tcp.local.`) discovery/advertising, verified `KOI/2` member calls through `koi-wire`, parallel fan-out, and workload recommender. | `#![forbid(unsafe_code)]`, platform-agnostic |
| [`crates/s2-web`](crates/s2-web) | Axum HTTP/1.1 router (`/api/v1/s2`, `/api/v1/policy`, `/api/v1/tile/{target}`, `/api/v1/{koi,codec,proto}`, `POST /mcp`), embedded zero-CDN Web Console, and SSE/Multipart/fMP4/binary streaming. | `#![forbid(unsafe_code)]`, platform-agnostic |
| [`crates/s2-cli`](crates/s2-cli) | Single-binary `s2` CLI (`serve`, `launch`, `mcp`, `setup`, `install`, `uninstall`, `logs`, `history`), text/JSON/binary renderers, and NDJSON/multipart `watch`. | `#![forbid(unsafe_code)]`, Windows, Linux, FreeBSD |

The [module guide](CONTINUATION.md#where-to-change-query-behavior) maps parsing,
watch subscriptions, transport handling and CLI output to their source files.

### Engine features

`s2-engine` enables `media` and `fleet` by default. For a smaller embedding,
set `default-features = false` on the engine dependency and add only the
features you use. Check the resolved features if another dependency also
pulls in the engine.

| Build | What it includes |
| --- | --- |
| `cargo check -p s2-engine --no-default-features` | Core queries, policy and inventory watches |
| `--no-default-features --features media` | Media pipelines and `linqr-fs` file notifications |
| `--no-default-features --features fleet` | Fleet query execution and global merging |
| `cargo build -p s2-cli --features history` | Explicit snapshot recording and bounded local SQLite history |

The default CLI has no SQLite dependency. [History and embedding examples](docs/HOWTO.md#embedding-options-and-history)
cover storage limits and reads. The [rule proofs](crates/s2-engine/tests/verify_rules.rs)
use LinqR's `verify` feature only in tests.

## Agent benchmarks

[![S²-Bench #2: Cold Native Shell vs. S² Across Cloud & Local 24 GB GPU](bench/readme_bench_card.png)](bench/REMEDIATION_RESULTS.md)

S² has been evaluated on a live Windows 11 workstation in isolated empty working directories across two CLI benchmark suites (single-host `n=1` per config; see each report for methodology, caveats, and raw traces):

- [S²-Bench #2: 4-vendor OS diagnosis and safe remediation](bench/REMEDIATION_RESULTS.md) (77 runs across Anthropic Claude, OpenAI Codex, Zhipu GLM, and local 24 GB GPU Qwen3 models): Claude Sonnet (`high`) dropped from 288.5s ($0.42, 17 calls) in Cold Native Shell to 54.8s ($0.20, 6-8 calls) using `s2 ask` or `s2 doctor`, with 100% of frontier `s2 doctor` runs verifying blast radius via `--dry-run` (0% in Cold Shell). Local `qwen3:4b-instruct` (2.5 GB, $0.00) rose from 1/3 recall in Cold Shell to 3/3 exact evidence in 9.3s (`s2 doctor`) and 13.8s (`s2 ask`), though local models did not run `--dry-run` on their own. Raw logs: [bench/REMEDIATION_RAW_DATA.md](bench/REMEDIATION_RAW_DATA.md).
- [S²-Bench v0.1: 3-arm capability discovery](bench/RESULTS.md): compares Cold Native Shell (16 calls, ~3m 50s) against ambient `s2` with zero syntax hints (4 calls, ~30s) and a 25-token seed hint (4 calls, ~28s), plus `linqr-wire` outlining build-size benchmarks (26.0 MB down to 8.2 MB static `x86_64-musl`).

## Contributing and documentation

For namespace design, see the [S² naming standard](docs/namespaces/STANDARD.md) and the [runtime manifest](docs/namespaces/MANIFEST.md). See [reading and querying resources](docs/namespaces/USAGE.md) for CLI, HTTP and MCP examples.

Running S² on a different Linux distro, Wayland compositor, FreeBSD desktop, or new OS? Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [Hardware and OS collaboration playbook](docs/adapters/ADAPTER_PLAYBOOK.md) (with copy-paste prompts for coding agents and golden-fixture rules).

- [Vision and Prelude policy (`VISION.md`)](VISION.md): design thesis, [S²:Prelude](VISION.md#prelude) pre-1.0 stability policy, and graduation criteria for `1.0.0`.
- [5-minute quickstart (`docs/QUICKSTART.md`)](docs/QUICKSTART.md): installation, first commands, unquoted LINQ, dry-run plans, streams, Web Console, Koi, and MCP.
- [Practical recipes and how-to guide (`docs/HOWTO.md`)](docs/HOWTO.md): hardware triage, service audits, status bars, `/api/v1/s2` HTTP/WireQuery automation, MCP integration, Koi mesh, Rust embedding, media capture, consoles, and fleet suitability.
- [Hot query codec and wire outputs (`docs/CODEC.md`)](docs/CODEC.md): `linqr-codec` dialect setup, CBOR/Protobuf v3/`.proto3` wire contracts, display compression options and requested frame rates.
- [Security model and policy reference (`SECURITY.md`)](SECURITY.md): threat model, trust rings, bind/mDNS defaults, authentication boundaries, and `policy.json` schema.
- [Per-OS adapter lessons ledger (`docs/adapters/README.md`)](docs/adapters/README.md): verified hardware quirks, open contribution gaps, and per-OS ledgers ([Windows](docs/adapters/windows.md), [Linux](docs/adapters/linux.md), [FreeBSD](docs/adapters/freebsd.md)).
- [Contributing guide (`CONTRIBUTING.md`)](CONTRIBUTING.md) and [Adapter playbook (`docs/adapters/ADAPTER_PLAYBOOK.md`)](docs/adapters/ADAPTER_PLAYBOOK.md): audit checklist, wiring map, and PR verification gates.
- [Trustworthy observations and fleet workload recommendations (`docs/epics/trustworthy-fleet-queries.md`)](docs/epics/trustworthy-fleet-queries.md): closed S², Koi, and LinqR integration epic.
- [Architecture and product RFC (`s2_semantic_substrate_rfc.md`)](s2_semantic_substrate_rfc.md): historical design proposal and architectural background.
