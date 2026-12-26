# S² (Semantic Substrate): product and architecture proposal

> Historical architecture proposal: this RFC captured the initial v0.1-v0.3 design vision and is superseded by the shipped documentation in [README.md](README.md), [docs/HOWTO.md](docs/HOWTO.md), [docs/CODEC.md](docs/CODEC.md), and [SECURITY.md](SECURITY.md). Key differences in the shipped implementation: S² is now an 8-crate workspace (including `s2-adapter-freebsd`, with no `s2-core` crate or `s2s` binary), HTTP uses the single-flow `/api/v1/s2` API, and cross-node verified traffic uses Koi Certmesh HTTPS rather than SSH tunneling.

- Status: Historical RFC (original v0.1-v0.3 synthesis)
- Scope: cross-platform semantic command, introspection, Machine Card mesh, and reactive telemetry plane (`Linux` and `Windows` verified across 4 physical hosts, `macOS` reserved slot, tethered peripherals, LAN mesh)
- Core engine: Rust + `LinqR` (resource querying, Shell-Native LINQ translation, `linqr-wire` AST pushdown, and reactive streams)

## 1. Proposal summary

S² (Semantic Substrate) is a daemonless, single-binary userland CLI (`s2` / `s2s`) and embeddable Rust library workspace for system commands, introspection, and reactive events across mixed hardware and operating systems.

Instead of requiring humans, fleet scripts, desktop widgets, or AI agents to track divergent OS tools (`systemctl`, `rc-service`, Win32 SCM; `gsettings`, `hyprpaper`, KDE D-Bus, `IDesktopWallpaper`; `/proc` + `/sys` versus Win32 `SetupAPI`/`UcmCx`/ETW), S² puts OS-specific logic behind compile-time adapters (`L` for Linux, `W` for Windows, with `M` reserved for macOS) and exposes one unquoted, compact intent and topology interface on top.

Scope boundaries:
- Zero idle footprint: runs in userland under the caller's native OS identity (`s2` vs `sudo s2` or an elevated token), starts in milliseconds, and uses 0 bytes of background RAM when idle. It does not replace the init system or install a root daemon.
- 90% core, 10% capability-bound: covers the ~90% physical and logical state shared across machines using four data archetypes, and binds the remaining ~10% OS- or hardware-specific features (CoW snapshots, NTFS VSS, Windows UAC integrity, USB-C PD/Alt-Mode telemetry) to explicit capability facets instead of faking them.
- Paved road with native escape hatches: trims tokens and friction for common reads, reactive watches, and verified mutations by roughly an order of magnitude, while returning native backing paths, handles, and commands (`inspect --native`) whenever you need to drop down to OS tools.

## 2. Problem and motivation

### Mechanism fragmentation across operating systems

Workstations, homelabs mixing Windows GPU boxes with Arch/CachyOS desktops and Alpine thin clients, and coding or ops agents all hit the same OS fragmentation:

1. Orientation and discovery tax for agents: when an AI agent lands on a machine, it often spends thousands of tokens and 4-8 tool turns figuring out which OS family, desktop compositor, init system, packet filter, permission boundaries, and hardware bottlenecks it is dealing with. Small local models (3B-8B) frequently mix up `OpenRC`, `systemd`, `nftables`, and PowerShell flags. Injecting 80 verbose MCP JSON tool schemas up front trades orientation turns for heavy per-turn context bloat.
2. Flag memorization and brittle parsing for humans: operators switch flags across OSes and distros daily, and wire status bars, scripts, and monitoring hooks with `awk`/`grep` pipelines or slow PowerShell/CIM subprocesses that double-count bind mounts and subvolumes, hide physical cable bottlenecks, and wake CPUs on polling loops.
3. Earlier abstractions modeled internals or carried heavy requirements: PackageKit, CIM/WBEM, and config-management DSLs leaked internal tool mechanics (`firewall_chain_rule`), stopped at read-only SQL snapshots (`osquery`), required switching interactive shells (`Nushell`), or depended on root daemons.

### Serving humans and agents with one binary

Pitched only as AI agent middleware, S² would get ignored by sysadmins and power users. Built first as a fast terminal tool alongside `ripgrep`, `btop`, and `jq` (instant hardware anomaly callouts via `s2 this` and `s2 doctor`, clean TTY tables, event-driven streams for status bars, and embeddable Rust crates), people install it for day-to-day workstation use. Every machine where `s2` is installed then works for agents too, including small local models.

## 3. Design principles

1. Concentrate OS quirks in the adapters: mechanism differences (8 Linux Wayland/X11 wallpaper backends, Win32 `SetupAPI`/`UcmCx` USB-C port correlation) do not disappear. Solving them once inside typed compile-time adapters (`s2-adapter-linux`, `s2-adapter-windows`) keeps every script and LLM session from re-implementing them.
2. Compute derived domain fields: raw OS counters omit important context. Compute higher-order fields deterministically at construction time (`.bus.bottlenecked`, `.port.connector`, `.exposure`, `.flapping`, double-count-free Pool and Claims) and report anomalies directly.
3. Zero idle footprint, caller identity, embeddable core: no root daemon. Ship both a stateless userland binary and library crates (`s2-spec` and `s2-adapter-*` as a Rust `sysinfo` replacement), using kernel notifications (`udev`/netlink, Win32/ETW) instead of polling loops.
4. Unquoted shell-proof LINQ on the CLI, typed AST on the wire: every CLI command runs unquoted in `bash`, `zsh`, `fish`, `pwsh` 7, Windows `powershell.exe` 5.1, and `cmd.exe` without `$`, `|`, `>`, `&`, `@`, `(`, `{`, `[`, or trailing `,` shell hazards, and without nested quote-escaping inside LLM JSON tool calls. Both the CLI grammar and wire JSON/BSON ASTs lower into the same `LinqR` logical plan.
5. Cold discovery and verified convergence: `s2 describe` and `s2 ask` never wake sleeping hardware. Every mutation supports `plan` (`--dry-run`), pre-subscribes its post-condition stream (`within <dur>`) to catch silent exit-0 failures, or fails closed with a native `inspect` escape hatch.
6. Useful to humans and small local models alike: give terminal users immediate answers while removing OS flag trivia so 3B-8B local models can diagnose and manage hosts reliably.

## 4. Architecture and capabilities

### 4.1 Target paths and shell-proof batch grammar

To keep `argv` tokenization identical across POSIX shells and Windows PowerShell (where `@lan` triggers `@` variable splatting and `powershell.exe` 5.1 strips trailing `,` array separators), S² uses hierarchical target paths (`this`, `usb/...`, `lan/...`), singular/plural domain aliases (`service`/`services`, `device`/`devices`), and keyword connectors (`then` for sequential causal batches, `also` for concurrent scatter-gather). Local host scope (`this`) is implied when omitted, so `s2 services ...` and `s2 this services ...` are equivalent, while bare `s2 this` prints the host triage rollup:

```bash
# Instant host triage + synthetic anomaly callouts (~60-80 tokens on pipe, clean summary on TTY)
s2 this
s2 doctor

# Concurrent scatter-gather read in one invocation
s2 memory also storage also metrics

# Progressive zoom
s2 memory
s2 memory details
s2 user permissions

# Sequential causal batch: pre-flight checked as one unit, race-free watch pre-subscription
s2 wallpaper set zen.png then service nginx restart then watch service nginx where status=up within 5s

# Retargeting the exact same grammar to tethered peripherals or LAN peers (zero `@` splatting hazard)
s2 usb/pixel wallpaper set vertical.png --surface=lock
s2 lan/all memory details having pools where medium=vram and available_mb ge 6144
```

Comma separators `,` and quoted closure expressions remain valid inside `.s2` runbook files.

### 4.2 Shell-Native LINQ comprehension and `LinqR` translation

Unquoted pipes `|x|`, angle brackets `>=`, and nested Mongo `{"$elemMatch": {"$gte": ...}}` JSON break on the command line (where `$` expands in double quotes and `{}` collides with PowerShell `ScriptBlock`s). S² uses Shell-Native LINQ on the CLI and reserves JSON/BSON ASTs for machine-to-machine `linqr-wire` and `s2 mcp` transport:

- Unquoted clauses: `where`, `having <collection> where ...` (scoping multi-field predicates to one child element like LINQ `.Any(...)` or Mongo `$elemMatch` without brackets or lambdas), `orderby <field> [asc|desc]`, `take <n>`, `skip <n>`, `select <f1,f2,...>`.
- Shell-safe operators and shorthands: word operators (`eq`, `ne`, `gt`, `ge`, `lt`, `le`, `in`, `contains`, `and`, `or`, `not`) paired with `field=value` equality and bare boolean truthiness (`bus.bottlenecked` -> `bus.bottlenecked eq true`):
  ```bash
  # Bottlenecked USB-C devices
  s2 devices where port.connector=usb-c and bus.bottlenecked

  # Top 5 CPU-active processes sorted by memory
  s2 processes where cpu_ratio gt 0.10 orderby mem_mb desc take 5 select pid,name,mem_mb
  ```
- Shared `LinqR` lowering and pushdown: both Shell-Native LINQ and wire JSON/BSON ASTs compile into one `LinqR` expression plan, desugaring synthetic predicates (like `port.connector=usb-c`) into Stage-1 atomic enum pushdowns and supporting point-in-time snapshots as well as reactive kernel watches (lossy coalescing or durable `linqr-sqlite` cursors).

### 4.3 Cold discovery (`describe` and `ask`)

Humans and untrained LLMs do not need to guess field names, enum strings, or host capabilities:

1. `s2 describe` (table of contents): prints a ~25-token cold index of active domains on the target grouped by archetype.
2. `s2 [target] describe <domain>` (exact schema and facets): generated from a compile-time Rust macro (`#[derive(S2Resource)]` in `s2-spec`), emitting keys (`O(1)`), queryable fields, types, exact enum variants, `[synthetic]` markers, `having` sub-collections, mutation verbs, and active capability facets on `this` or `lan/<node>` in under 1 ms with no hardware I/O:
   ```text
   $ s2 describe devices
   domain:    devices (alias: device) | archetype: Topology
   adapter:   windows/setupapi+ucmcx (facets: usb_pd, pcie_link)

   keys & fields:
     id               str       [key, O(1)]
     name             str
     class            enum                    gpu | storage | net | display | usb | audio | input | other
     binding          enum                    bound | degraded | unbound
     port.connector   enum      [synthetic]   usb-c | usb-a | pcie | dp | hdmi | internal | unknown
     bus.family       enum                    usb | pci | thunderbolt | bluetooth | virtual
     bus.speed_mbps   u32?
     bus.max_mbps     u32?
     bus.bottlenecked bool      [synthetic]   True when speed_mbps < max_mbps

   collections (use `having <name> where ...`):
     exports          { domain: str, target_id: str }
     facets.usb_pd    { watts: f32, alt_mode: enum }
   ```
   One macro table backs four subsystems without schema drift: (a) `s2 describe`, (b) quote-free literal type coercion in the `LinqR` translator, (c) `having` scope switching and single-turn self-correcting enum errors (`invalid variant 'running' for service.status — valid: [up, down, starting, stopping, degraded]`), and (d) field/enum shell autocomplete (`s2 completions pwsh|bash|zsh|fish`).
3. `s2 ask "<intent>"` (cold semantic lookup): resolves natural-language intents in ~1-3 ms against pre-indexed command manifests (synonym-enriched BM25/FST plus feature-gated `ese` / `Model2Vec` quantized embeddings) with zero device wakeup, returning a ~15-token Shell-Native LINQ or verb template, addressable targets, and elevation status.

### 4.4 Machine Card (`MachineCard`, `s2 card`, `s2 lan cards`) and two-gear LAN execution

Modeled on the pull-out spec tag on enterprise servers, every S² host emits a compact `MachineCard` (`s2 card`) and advertises it passively over mDNS `_s2._tcp.local.` TXT records within a ~250-byte budget (fitting inside one Ethernet MTU, with no secrets, polling storms, or wake-on-LAN side effects):

```text
# ~250-byte _s2._tcp.local. TXT payload (conceptual wire keys)
v=1 host=workstation-01 os=win11 arch=x86_64 init=scm
cpu=16c/32t dram=65536 gpu="RX 7900 XTX" vram=24576
caps=dxgi_vram,win32_scm,win32_scm_notify,setupapi_cfgmgr32,iphelper_sockets,ntfs_vss
anomalies=0 port=7722
```

This supports a two-gear LAN query engine:
1. Gear 1: zero-TCP `LinqR` fleet table (`s2 lan cards`). Passive mDNS `_s2._tcp.local.` TXT records materialize directly as a queryable `LinqR` collection with no TCP handshakes:
   ```bash
   # Instant zero-TCP placement & capability query over multicast cache
   s2 lan cards where vram_mb ge 6144 and caps contains dxgi_vram orderby vram_mb desc
   ```
2. Gear 2: capability-pruned parallel `WireQuery` HTTP fan-out (`s2 lan/all ...`). When a query needs live telemetry (such as per-pool available VRAM, listening sockets, or service blast radius), `s2 lan/all ...` checks Gear-1 `MachineCard` records first to skip irrelevant peers (for example skipping Intel-only headless Stones when querying `memory where medium=vram`), then sends typed `linqr-wire` `WireQuery` requests in parallel over HTTP (`s2 serve`, port `7722`) only to matching nodes.

### 4.5 Four canonical collection archetypes

OS subsystems normalize into four recurring structural shapes inside `s2-spec`:

| Archetype | Structural invariant | Target domains |
| :--- | :--- | :--- |
| 1. Pool and claims | Outer physical capacity (`total`, `available`, `medium`) plus inner `shared[]` / `pools[]` claims (`used`, `limit`, `consumer`) to avoid double-counting | `memory` (DRAM, discrete VRAM, unified, `zram`, GPU shared apertures), `storage` (disks to volumes/subvols), `power` |
| 2. Topology and bindings | Physical/bus graph (`port`, `bus`) + driver `binding` (`bound`, `degraded`, `unbound`) + cross-domain `exports[]` | `devices` (unified cross-OS Device Manager), `ports` (`usb-c` multi-bus correlation), `ui/displays`, `net/interfaces`, `sockets` |
| 3. Lifecycle entities | Named state machines (`id`, `status`, `healthy`, `flapping`, `autostart`) + uniform outcome verbs (`start`, `stop`, `restart`, `enable`, `disable`) | `services` (`systemd`, `OpenRC`, `runit`, Win32 `SCM`), `processes`, `containers`, `scheduled_tasks` |
| 4. Signals and streams | Windowed utilization and stall saturation (`0.0..1.0`) + dimensional event records | `metrics` (compute/memory/IO/network saturation without raw-counter two-turn math), `events` |

### 4.6 Three-stage normalization, transactional mutations, and semantic snapshots

Adapters (`L`, `W`) do not format strings or invent JSON keys:
1. Stage 1 (raw adapter atoms): platform crates populate strict Rust structs and enums (`PortFamily::Usb`, `PortForm::C`, `speed_mbps: 480`, `max_speed_mbps: Some(10000)`), dumpable via `s2 debug dump-atoms --redact` as portable hardware test fixtures.
2. Stage 2 (agnostic constructor and pure synthesis in `s2-spec` / `s2-engine`): validates cross-field invariants and computes synthetic handles at construction time (`.port.connector`, `.bus.bottlenecked`, `.exposure`, `.usage_ratio`, `.pressure`, `.crashed`, `.blast_radius`).
3. Stage 3 (conformance, transactional mutations, and semantic diffing): checks referential integrity across `exports[]` pointers and governs state transitions:
   - `plan` (`--dry-run`): reports the resolved native mechanism (`backend: windows/win32-scm`, `linux/systemd`, or `linux/openrc`), required privileges, running-dependent `blast_radius`, and reversible pre-state.
   - `converge`: pre-registers the post-condition event stream before changing state and waits for convergence (`within <dur>`), returning a `MutationReceipt` with pre-state and native escape hatches.
   - `fail-closed`: if a host config cannot be mutated safely (such as a hand-edited `/etc/nftables.conf`), S² does not rewrite text files blindly; it returns `UnsupportedBackend { inspect }` so the operator or agent can inspect natively.
   - `s2 snapshot` / `s2 diff <snap>` (v0.3 target): captures a deterministic JSON snapshot of normalized host state (`ThisRollup`, memory and storage pools, topology, services, listening sockets, and `doctor` findings) and computes a structured diff after an operator change or agent session, showing new ports, service state changes, memory or storage shifts, and new anomalies in one command.

### 4.7 Dual agent harness: direct CLI and 2-tool `s2 mcp` (`stdio`)

- Shell-enabled agents invoke `s2` directly in `bash` or `pwsh` with zero upfront schema overhead.
- Sandboxed or GUI agents use `s2 mcp` (`crates/s2-cli/src/mcp.rs`), a newline-delimited JSON-RPC 2.0 MCP server over `stdin`/`stdout` (`initialize`, `ping`, `tools/list`, `tools/call`) exposing two tools: `s2_discover` (wrapping cold zero-I/O `help`, `describe`, and `ask`) and `s2_exec` (executing Shell-Native LINQ queries, `doctor` audits, `--dry-run` mutation plans, or typed `WireQuery` ASTs). The full schema is under 250 tokens, roughly 1/30th the context cost of multi-tool MCP servers.

### 4.8 Tier-0 capability namespace tree, monikers, and MIME-agnostic control plane

Alongside telemetry collections (`memory`, `storage`, `devices`, `services`, `processes`, `sockets`, `metrics`), S² puts cross-OS host controls under a hierarchical namespace tree discoverable through `s2 capabilities` (aliases `caps`, `ns`) and `s2 describe <ns>`:

- Dot for namespace hierarchy, slash for collection instance key: canonical capabilities live under `system.*` (such as `system.audio.volume`, `system.appearance.background.image`). Collection item addressing uses a shell-safe slash (`audio.devices.playback/stereo-mix.volume`), while bracket sugar (`audio.devices.playback[stereo-mix].volume`) normalizes to the same `NamespacePath` for runbooks, Workbench, and MCP callers. Bare singular `audio.device` maps to `system.audio.devices` while keeping `audio.device.playback` and `audio.device.recording` active-default references.
- 8 Tier-0 namespaces and authorized short monikers:
  - Wave 1: `system.audio` (`audio`), `system.appearance` (`appearance`), `system.clock` (`clock`, `time`), `system.clipboard` (`clipboard`, `clip`).
  - Wave 2 (reserved in the moniker table from day 1): `system.power` (`power`), `system.display` (`display`, `displays`), `system.network` (`network`, `net`), `system.notify` (`notify`).
- Uniform verb triad and typed degradation: `get <ns>` (or bare `<ns>`), `set <ns> <arg0> [arg1...] [--dry-run]`, and `run <ns> [arg0...] [--dry-run]` share `Ref` validation, shell-safe color normalization (`ffffff`, `#fff`, or CSS names to `#rrggbb`), `NamespaceReceipt` responses, and sibling hints on `CapabilityUnavailable` errors. Typed collections (`system.audio.devices*`, `system.clipboard.mime`) run through the `LinqR` query engine.
- MIME-agnostic clipboard (`sensitivity: secret`): `system.clipboard` treats clipboard payloads as MIME-typed blobs (`text/plain;charset=utf-8`, `text/html`, `image/png`, files, binary), paired with `system.clipboard.mime` format inspection and `system.clipboard.clear`. Active top-level `system.*` roots are advertised on `MachineCard.caps` for zero-TCP LAN awareness.

## 5. Red-team audit: hard questions and architectural answers

| Question | Answer in S² |
| :--- | :--- |
| 1. "Doesn't an OS operational plane require a privileged root daemon (re-creating Docker-socket / PID-1 bloat)?" | No. `s2` runs as stateless userland execution like `git` or `ip`. Privilege separation, blind key signing (`ssh-agent`/`keyctl`), read-only telemetry sockets, and mDNS discovery (`Koi`) already exist as OS primitives. `s2` runs under the caller's UID/token and composes with them. |
| 2. "What stops a malicious third-party plugin or LAN peer from poisoning `s2 ask` with prompt-injected commands?" | Strict AST templates and trust tiers. Provider manifests cannot emit free-form prose instructions or multi-clause `then` chains. Each advertised template is parsed and validated as a single-domain AST node tagged by trust tier (`system`, `user`, `peer`). |
| 3. "Won't parallel scatter-gather across adapters wake sleeping SATA disks, `D3cold` GPUs, and USB phones?" | Cold discovery is separate from live execution. `s2 describe` and `s2 ask` read compiled-in schema metadata and passive capability state with zero device I/O. Hardware probes only run when a caller explicitly queries or mutates that domain. |
| 4. "Doesn't supporting mutations like `wallpaper` or `firewall` require 6-8 backends on Linux plus Win32 plumbing?" | Yes, and absorbing that fragmentation once is the goal. Putting those backends behind `s2-adapter-{linux,windows}` (with post-condition verification and fail-closed `inspect` escape hatches) keeps users, bar scripts, and LLMs from re-implementing them. |
| 5. "Won't shell metacharacters break LINQ queries across `bash`, `zsh`, and Windows PowerShell?" | Uniform paths (`lan/all` instead of `@lan`), keyword connectors (`then`, `also` instead of stripped commas), and word-operator LINQ (`where`, `having`, `ge`, `and`) pass identically through `bash`, `zsh`, `fish`, `pwsh` 7, `powershell.exe` 5.1, and `cmd.exe` without quotes. |
| 6. "Who supervises 24/7 standing `watch` reflexes if `s2` has no daemon, and how is `lan/*` remote execution secured?" | Reuse existing OS supervisors. Interactive watches live with the caller's process (for status bars and TUIs); persistent reflexes run as standard OS service units (`systemd --user`, `OpenRC`, Win32/Task Scheduler) invoking `s2 watch` with circuit-breaker ceilings. Cross-node `lan/*` telemetry uses mTLS (`Koi` / `linqr-wire`), and remote mutations tunnel over SSH or native principals. |
| 7. "Does this beat a directory of 30 JSON-emitting shell scripts + `SKILL.md` by 10x, or only 1.3x?" | It outperforms shell scripts on five fronts: (1) native single-binary Linux and Windows execution without bash or PowerShell forks, (2) static type checking via `s2 describe`, (3) whole-batch pre-flight checks before step 1 mutates state, (4) race-free mutation-to-stream convergence receipts, and (5) federated `LinqR` pushdown across `lan/*` and tethered devices. |
| 8. "What about the `$PATH` binary collision with `s2-streamstore` (`s2-cli`)?" | Keep S² (Semantic Substrate) as the spec and workspace name (`s2-spec`, `s2-core`, `s2-adapter-{linux,windows}`), and ship `s2s` as a collision-free binary name alongside a conflict-aware `s2` alias/binary option. |

## 6. Strategic opportunities

1. Making small local models (3B-8B) viable sysadmins (S²-Bench): small on-device models struggle with OS flag diversity. Moving dialect details into `s2-adapter-*` and schema lookup into `s2 describe` and `s2 ask` lets a local 3B-8B model diagnose and operate both Windows and Linux hosts. Benchmarking 25 cross-OS tasks (Raw Shell vs Multi-Tool MCP vs S²) across frontier and 4B/8B models tests accuracy, latency, and token cost directly.
2. Immediate terminal value (`s2 this` and `s2 doctor`): surface cross-domain hardware and OS findings right after install that no single existing CLI shows together: *"10 Gbps USB-C SSD on port 2 is bottlenecked by a USB 2.0 cable (480 Mbps); service `caddy` flapped 3x in 10m; `0.0.0.0:5432` is LAN-exposed with no active packet filter; memory stall pressure is 0.78."*
3. Event-driven backend for desktop status bars and widgets: desktop bars (`Waybar`, `Quickshell`, `AGS` on Linux; `Yasb`, `Zebar` on Windows; `SketchyBar` on macOS) commonly run dozens of polling scripts that wake the CPU. `s2 watch ...` streams NDJSON from kernel notifications (`udev`/netlink, Win32/ETW) without polling overhead, fitting directly into dotfile setups.
4. `s2-core` and adapters as a Rust `sysinfo` crate: exposing `s2-spec` and `s2-adapter-{linux,windows}` as CLI-free library crates lets Rust TUIs, game launchers, build tools, and local AI runners (checking dedicated VRAM and shared GPU apertures) embed S² directly and contribute adapter fixes back.
5. Standing reflexes at the edge (100x-1,000x inference and wakeup savings): instead of waking a cloud model or sleeping LAN GPU every 30 seconds to check health, an agent can compile a `LinqR` stream reflex (`watch metrics, services where ... -> local mitigation -> escalate only if post-condition fails`) running in ~3 MB of RAM at native Rust speed. The LLM writes the reflex and handles exceptions instead of running the polling loop.
6. Zero-stack fleet queries and local AI placement over `lan/*`: combining normalized schemas with `linqr-wire` and mDNS/certmesh discovery (`Koi`) turns a mixed Windows and Linux homelab or edge cluster into a queryable state store in under 30 ms, answering questions like *"Which quiet node on `lan/all` has >= 8 GB free VRAM, AC power, and no thermal throttling?"* without Prometheus, Consul, or Ansible.
7. Post-condition receipts and coding-agent diffs: `then watch ... within 5s` catches silent exit-0 service failures, and `s2 snapshot` / `s2 diff <snap>` gives coding-agent harnesses a structured audit of every port, process, service, pool claim, or permission altered during a session.
8. Causal ring buffer (`linqr-sqlite`) and portable `.s2` runbooks: an optional 16-32 MB `linqr-sqlite` ring buffer can record state transitions for time-travel queries (*"What changed on `this` in the 60s before `net/eth0` dropped?"*), while generic `.s2` runbooks (`diagnose-usb-bottleneck.s2`, `reclaim-storage.s2`) run across Windows, Alpine, and Arch/CachyOS.
9. Path from S²-Ready to S²-Native ("Stones"):
   - Phase 1 (S²-Ready): single binary drops onto existing Windows and Linux machines, handling existing OS interfaces through `W` and `L` adapters (using `systemd` Varlink where present on modern Linux).
   - Phase 2 (S²-Native): minimalist appliance and edge OS images ("Stones") expose native IPC/Varlink sockets mapping 1:1 to `s2-spec` contracts.

## 7. Live 4-machine validation, adapter lessons ledger, and 3-arm benchmark

### 7.1 Live 4-machine hardware validation

S² v0.2-v0.3 was deployed and verified on four physical machines spanning Windows 11, rolling-release Linux, Debian server, and low-power thin-client hardware:

| Host | OS and supervisor | Hardware profile | Hardware findings absorbed |
| :--- | :--- | :--- | :--- |
| `workstation-01` | Windows 11 Pro 26H2 (Win32 SCM) | AMD Radeon RX 7900 XTX (24 GiB), DisplayLink USB Indirect Display, Realtek 2.5GbE, NVMe + SATA AHCI | Suppressed DisplayLink phantom DXGI mirror (48 GiB to 24 GiB); switched to budget-derived VRAM and `NtQuerySystemInformation` for unprivileged `svchost.exe` memory; added reverse-BFS SCM `blast_radius` (81 running `RpcSs` dependents); normalized Win11 Registry `ProductName`; linked `HDC` AHCI parents and idle GPU PCIe Gen; verified PowerShell 5.1 shell-safe grammar (`lan/all`, `then`/`also`). |
| `node-cachyos` | CachyOS Linux (`systemd`, GLIBC 2.44) | NVIDIA GeForce RTX 3050 (8 GiB, x8-in-x16 slot), Btrfs 7-subvolume root (`/dev/sda2`) | Deduplicated 7 Btrfs subvolumes (`3.24 TB` to `484 GB`, labeled `btrfs: 7 subvols`); added PCI `0x10de`-gated `nvidia-smi` VRAM telemetry; suppressed duplicate `.1` GPU HDMI audio function while flagging the x8-vs-x16 lane bottleneck. |
| `node-debian-srv` | Debian 13 Server (`systemd`, GLIBC 2.41) | Intel Core i5-13500, LVM `dm-0` over NVMe (`CT500P5PSSD8`), MongoDB (`tcp/27017`) | Traversed `/sys/block/dm-0/slaves/` to find the NVMe hardware and drive model; confirmed zero `nvidia-smi` subprocesses on an Intel host; documented the unprivileged `/proc/<root-pid>/fd/*` socket ownership boundary; verified the static `x86_64-musl` binary eliminating GLIBC 2.44 vs 2.41 drift. |
| `node-debian-tc` | Debian 13 Thin Client (`systemd`) | Dell Wyse 5070, Intel Pentium Silver J5005, LVM `dm-0` over 64 GB SATA flash | Verified multi-hop `dm-*` slave resolution to the physical SATA bus, low memory footprint, and zero-overhead cold discovery on low-power Stone hardware. |

### 7.2 Per-OS adapter lessons ledger

Every OS quirk encountered on physical hardware is recorded once, bound to an S² capability handle advertised on the host's Machine Card, and locked in with a regression test:

- Contract and matrix: [`docs/adapters/README.md`](./docs/adapters/README.md) defines the Adapter Lessons Contract (hardware quirk, capability handle, code and test anchor) and tracks Windows (`W`), Linux (`L`), and the reserved macOS (`M`) slot.
- Windows ledger: [`docs/adapters/windows.md`](./docs/adapters/windows.md) covers 7 verified lessons across `dxgi_vram`, `setupapi_cfgmgr32`, `nt_process_info`, `win32_scm`, `win32_host`, and `shell_native_linq`.
- Linux ledger: [`docs/adapters/linux.md`](./docs/adapters/linux.md) covers 5 verified lessons across `procfs_storage_dedup`, `sysfs_dm_slaves`, `nvidia_vram`, `proc_net_sockets`, and `systemd`/`openrc` plus static `x86_64-musl`.

### 7.3 3-arm machine capability discovery benchmark

To measure S²'s empirical effect on frontier models and small local models (3B-8B) without cherry-picking prompts, S²-Bench tests identical cross-OS diagnostic and operational tasks (hardware bottlenecks, VRAM/storage headroom, service blast radius, wildcard port exposure, and dry-run plans across Windows and Linux) under a 3-arm protocol:

| Benchmark arm | Harness setup | What it measures |
| :--- | :--- | :--- |
| Arm 1: Cold Native Shell | Stock `bash` / `pwsh` only (`s2` absent) | Baseline OS dialect friction, orientation turns, parsing failures, and OS-quirk traps (Btrfs 7x storage inflation, DisplayLink 2x VRAM, Win11 Registry `ProductName`). |
| Arm 2: Ambient `s2` | `s2` on `$PATH` with 0 prompt tokens mentioning it | Organic discoverability when an agent explores host tools or encounters `s2 --help`, `s2 describe`, and `s2 ask` unprompted. |
| Arm 3: 25-token seed hint | `s2` on `$PATH` plus a ~25-token system hint (*"Host has `s2`; prefer `s2 this`, `s2 describe`, and `s2 ask` before raw OS commands"*) | Amortized efficiency of cold discovery and Shell-Native LINQ versus raw shells (Arm 1) and 80-tool MCP schemas, measuring accuracy, tool turns, wall-clock latency, and total tokens. |

## 8. Implementation status (v0.1-v0.2) and v0.3 roadmap

### Verified workspace spine (`sylin-org/s2`)

The 6-crate workspace is built, tested, and verified on Windows 11 and Linux (`x86_64-unknown-linux-musl`):
- `s2-spec`: 4 archetype models (`MemoryPool`, `StorageVolume`, `DeviceRecord` + `DeviceExport`, `ServiceRecord` + `ServiceDependency`, `ProcessRecord`, `SocketBinding`, `MetricSample`, `ThisRollup`, `DoctorReport`, `MutationReceipt`), `LinqR` `Queryable` + `#[rules]` policy checks, and cold schema descriptors for `s2 describe`.
- `s2-adapter-windows`: direct `windows-rs` FFI over Win32, DXGI 1.4, WDK `NtQuerySystemInformation`, SetupAPI/CfgMgr32, IP Helper, and Win32 SCM + `NotifyServiceStatusChangeW` (no PowerShell or WMIC subprocesses).
- `s2-adapter-linux`: `#![forbid(unsafe_code)]` `/proc` + `/sys` + DRM + `0x10de`-gated `nvidia-smi` + `systemd`/`OpenRC` adapter shipped as a portable static `x86_64-musl` binary.
- `s2-engine`: Shell-Native LINQ parser (`where`, `having`, `orderby`, `skip`, `take`, `select`, `count`, `exists`, `then`, `also`), `LinqR` / `linqr-wire` query execution, `s2 ask` cold semantic lookup, `evaluate_doctor`, and reactive `watch` streams.
- `s2-web`: embedded Axum HTTP/JSON/SSE server (`s2 serve`, default port `7722`).
- `s2-cli` (`s2`): TTY tables, `--json` / `--compact` structured pipes, NDJSON watch streaming, and the 2-tool `s2 mcp` (`stdio`) JSON-RPC 2.0 server (`s2_discover`, `s2_exec`).

### v0.3 next milestones

1. Machine Card and two-gear LAN mesh (`s2 card`, `s2 lan cards`, `s2 lan/all`): `MachineCard` serialization (~250-byte mDNS `_s2._tcp.local.` TXT record), Gear-1 zero-TCP mDNS `LinqR` fleet queries, and Gear-2 capability-pruned parallel `WireQuery` HTTP fan-out.
2. Semantic state diffing (`s2 snapshot`, `s2 diff <snap>`): deterministic host-state snapshots and structured deltas for operator verification and coding-agent blast-radius audits.
3. Unprivileged socket boundary and granular capability advertising: promote `SocketBinding.pid` to `Option<u64>` (`pid: null` / `"unprivileged"` on inaccessible Linux `/proc/<root-pid>/fd/*` sockets) and advertise fine-grained capability handles (`nt_process_info`, `win32_host`, `procfs_storage_dedup`, `sysfs_dm_slaves`, `nvidia_vram`) directly on `MachineCard`.
4. 3-arm discovery benchmark publication: run Arm 1 (Cold Native Shell) vs Arm 2 (Ambient `s2`) vs Arm 3 (25-token seed hint) across `workstation-01`, `node-cachyos`, `node-debian-srv`, and `node-debian-tc` on frontier and local 4B-8B models.
