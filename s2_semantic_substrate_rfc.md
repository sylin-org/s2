# $S^2$ (Semantic Substrate): Product & Architecture Proposal

**Status:** Draft RFC / v0.2 Architecture & First-Principles Synthesis  
**Scope:** Cross-Platform Semantic Command, Introspection & Reactive Telemetry Plane (`Linux` + `Windows` first, `macOS` slot, Tethered Peripherals, LAN Mesh)  
**Core Engine:** Rust + `LinqR` (Resource Querying, Shell-Native LINQ Translation & Reactive Streams)

---

## 1. Executive Proposal

**$S^2$ (Semantic Substrate)** is a daemonless, single-binary operational userland (`s2` / `s2s`)—and an embeddable Rust library workspace—that acts as an agnostic command, introspection, and reactive event plane across heterogeneous hardware and operating systems.

Instead of forcing humans, fleet scripts, desktop widgets, or AI agents to memorize decades of divergent OS mechanisms—`systemctl` vs. `rc-service` vs. Win32 SCM; `gsettings` vs. `hyprpaper` vs. KDE D-Bus vs. `IDesktopWallpaper`; `/proc` + `/sys` vs. Win32 `SetupAPI`/`UcmCx`/ETW—$S^2$ pushes irreducible OS complexity down to a compile-time **Adapter Seam** (`L` for Linux, `W` for Windows, with `M` reserved for macOS) while exposing a unified, zero-quote, token-dense **Intent & Topology Contract** northbound.

$S^2$ is explicitly **not** a replacement init system, a background root daemon, or a Lowest-Common-Denominator jail:
* **Zero idle footprint:** Runs strictly in userland under the caller's native OS identity (`s2` vs. `sudo s2` / elevated token), booting in milliseconds and consuming 0 bytes of background RAM when idle.
* **90% Core / 10% Capability-Bound:** Captures the ~90% physical and logical realities shared by modern machines through four universal data archetypes, while binding the ~10% OS- or hardware-specific superpowers (CoW snapshots, NTFS VSS, Windows UAC integrity, USB-C PD/Alt-Mode telemetry) to explicit capability facets—never faked or emulated poorly.
* **Paved road with native escape hatches:** Optimizes common reads, reactive watches, and verified mutations by roughly an order of magnitude in tokens and cognitive friction, while exposing native backing paths, handles, and tools (`inspect --native`) whenever an operator or agent wants to pop the hood.

---

## 2. The What & The Why

### The Problem: Accidental Dialect Friction
Modern computing environments—from polyglot workstations and homelabs mixing Windows GPU rigs, Arch/CachyOS desktops, and Alpine thin clients to autonomous coding/ops agents—suffer from severe **mechanism fragmentation**:

1. **The Orientation & Discovery Tax (Silicon):** When an AI agent lands on a machine, it routinely burns thousands of tokens and 4–8 tool turns just figuring out *which universe* it is in (OS family, desktop compositor, init system, packet filter flavor, permission boundaries, hardware bottlenecks) before doing useful work. Meanwhile, small local models (3B–8B) outright fail because they conflate `OpenRC`, `systemd`, `nftables`, and PowerShell flags. Injecting 80 verbose MCP JSON tool schemas up front only trades orientation turns for massive per-turn context bloat.
2. **Muscle-Memory & Parsing Drift (Meat):** Human operators context-switch flags across OSs and distros daily, while gluing status bars, scripts, and monitoring hooks together with fragile `awk`/`grep` pipelines or slow PowerShell/CIM subprocesses that double-count bind mounts/subvolumes, hide physical cable bottlenecks, and poll CPUs awake.
3. **Past Abstractions Modeled Internals, Not Intent:** Earlier unification efforts (PackageKit, CIM/WBEM, configuration-management DSLs) leaked internal tool mechanics (`firewall_chain_rule`), stopped at read-only SQL snapshots (`osquery`), required adopting a brand-new interactive shell (`Nushell`), or imposed heavy root daemons.

### The Insight: Dual-Audience Trojan Horse
If $S^2$ is pitched solely as "AI agent middleware," traditional sysadmins and UNIX/Windows power users will ignore it. By building $S^2$ first as the **`ripgrep` / `btop` / `jq` modernization of system introspection and operations**—instant hardware anomaly callouts (`s2 this` / `s2 doctor`), blazing-fast TTY tables, zero-polling event streams for status bars, and embeddable Rust crates—humans install it because it improves *their* daily machine life. Every machine where $S^2$ lands simultaneously becomes **100% Agent-Ready** out of the box—even for small on-device models.

---

## 3. Foundational First Principles

1. **Absorb Irreducible Entropy at the Adapter Seam:** OS mechanism fragmentation (e.g., 8 Linux Wayland/X11 wallpaper backends or Win32 `SetupAPI`/`UcmCx` USB-C port correlation) never goes away. Concentrating 100% of that systems work once inside typed compile-time adapters (`s2-adapter-linux`, `s2-adapter-windows`)—rather than leaking it to 100,000 scripts and LLM sessions—is $S^2$'s primary moat.
2. **Synthesize Domain Physics, Not Just Raw Facts:** Raw OS counters lie by omission. Deterministically compute higher-order truths at construction time (`.bus.bottlenecked`, `.port.connector`, `.exposure`, `.flapping`, double-count-free `Pool & Claims`) and surface actionable anomalies out of the box.
3. **Zero Idle Footprint, Caller Identity, Embeddable Core:** No root God-daemon. Ship both a stateless userland binary and clean library crates (`s2-spec` + `s2-adapter-*` as the next-generation Rust `sysinfo` crate), driven by native kernel event notifications (`udev`/netlink, Win32/ETW) rather than polling loops.
4. **Zero-Quote, Shell-Proof LINQ Northbound / Typed AST on the Wire:** Every CLI command must survive `bash`, `zsh`, `fish`, `pwsh` 7, stock Windows `powershell.exe` 5.1, and `cmd.exe` **unquoted**—with zero `$`, `|`, `>`, `&`, `@`, `(`, `{`, `[`, or trailing `,` shell hijacking, and zero nested quote-escaping inside LLM JSON tool calls. Both the CLI grammar and wire JSON/BSON ASTs lower into the exact same `LinqR` logical plan.
5. **Cold Discovery Triad & Verified Convergence:** `s2 describe` and `s2 ask` never wake sleeping hardware. Every mutation supports `plan` (`--dry-run`), pre-subscribes its post-condition stream (`within <dur>`) to eliminate "exit-0 lies," or fails closed with a native `inspect` escape hatch.
6. **Elevate Humans and Small Local Models Alike:** Delight terminal users in 10 seconds while removing OS dialect memorization so even local 3B–8B models can reliably diagnose and operate any host.

---

## 4. Core Architecture & Capabilities

### 4.1 Uniform Target Paths & Shell-Proof Batch Grammar
To guarantee identical `argv` tokenization across POSIX shells and Windows PowerShell (where `@lan` triggers `@` variable splatting and stock `powershell.exe` 5.1 strips trailing `,` array separators), $S^2$ uses **uniform hierarchical target paths** (`this`, `usb/...`, `lan/...`), **singular/plural domain aliases** (`service`/`services`, `device`/`devices`), and **explicit keyword connectors** (`then` for sequential causal batches, `also` for concurrent scatter-gather):

```bash
# Instant host triage + synthetic anomaly callouts (~60-80 tokens on pipe, clean summary on TTY)
s2 this
s2 this doctor

# Concurrent scatter-gather read in one invocation
s2 this memory also storage also metrics

# Progressive zoom
s2 this memory
s2 this memory details
s2 this user permissions

# Sequential causal batch: pre-flight checked as one unit, race-free watch pre-subscription
s2 this wallpaper set zen.png then service nginx restart then watch service nginx where status=up within 5s

# Retargeting the exact same grammar to tethered peripherals or LAN peers (zero `@` splatting hazard)
s2 usb/pixel wallpaper set vertical.png --surface=lock
s2 lan/all memory details having pools where medium=vram and available_mb ge 6144
```
*(Note: Comma separators `,` and quoted closure expressions remain valid inside `.s2` runbook files.)*

### 4.2 Shell-Native LINQ Comprehension & `LinqR` Translation
Instead of forcing unquoted pipes `|x|`, angle brackets `>=`, or deeply nested Mongo `{"$elemMatch": {"$gte": ...}}` JSON onto the command line (where `$` expands in double quotes and `{}` collides with PowerShell `ScriptBlock`s), $S^2$ exposes **Shell-Native LINQ Comprehension** northbound while reserving **JSON/BSON ASTs** for machine-to-machine `linqr-wire` and `s2 mcp` transport:

* **Zero-Quote Clauses:** `where`, `having <collection> where ...` (scoping multi-field predicates to a single child element like LINQ `.Any(...)` / Mongo `$elemMatch` without brackets or lambdas), `orderby <field> [asc|desc]`, `take <n>`, `skip <n>`, `select <f1,f2,...>`.
* **Shell-Safe Operators & Shorthands:** Word operators (`eq`, `ne`, `gt`, `ge`, `lt`, `le`, `in`, `contains`, `and`, `or`, `not`) paired with ergonomic `field=value` equality and bare boolean truthiness (`bus.bottlenecked` -> `bus.bottlenecked eq true`):
  ```bash
  # Bottlenecked USB-C devices
  s2 this devices where port.connector=usb-c and bus.bottlenecked

  # Top 5 CPU-active processes sorted by memory
  s2 this processes where cpu_ratio gt 0.10 orderby mem_mb desc take 5 select pid,name,mem_mb
  ```
* **Unified `LinqR` Lowering & Pushdown:** Both Shell-Native LINQ and wire JSON/BSON ASTs compile into the same `LinqR` expression plan, desugaring synthetic predicates (like `port.connector=usb-c`) into fast Stage-1 atomic enum pushdowns and supporting both point-in-time snapshots and reactive kernel watches (**lossy coalescing** vs. **durable `linqr-sqlite` cursors**).

### 4.3 The Zero-Hallucination Discovery Triad (`describe` + `ask`)
Humans and untrained LLMs never have to guess field names, enum strings, or host capabilities:

1. **`s2 describe` *(Table of Contents)*:** Emits a ~25-token cold index of all domains active on the target grouped by archetype.
2. **`s2 [target] describe <domain>` *(Exact Schema & Facets)*:** Driven directly from a single compile-time Rust macro (`#[derive(S2Resource)]` in `s2-spec`), emitting keys (`O(1)`), queryable fields, types, exact enum variants, `[synthetic]` markers, `having` sub-collections, mutation verbs, and active capability facets on `this` or `lan/<node>` in `<1 ms` with zero hardware I/O:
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
   **One macro table powers four subsystems with zero schema drift:** (a) `s2 describe`, (b) quote-free literal type coercion in the `LinqR` translator, (c) `having` scope switching and 1-turn self-correcting enum errors (`invalid variant 'running' for service.status — valid: [up, down, starting, stopping, degraded]`), and (d) field/enum shell autocomplete (`s2 completions pwsh|bash|zsh|fish`).
3. **`s2 ask "<intent>"` *(Cold Semantic Lookup)*:** Resolves fuzzy natural-language intents in ~1–3 ms against pre-indexed command manifests (synonym-enriched BM25/FST + feature-gated `ese` / `Model2Vec` quantized embeddings) with zero device wakeup—returning a ~15-token Shell-Native LINQ / verb template, live addressable targets, and elevation status.

### 4.4 The Four Canonical Collection Archetypes
Rather than inventing dozens of ad-hoc schemas, OS subsystems normalize into four recurring structural shapes inside `s2-spec`:

| Archetype | Structural Invariant | Target Domains |
| :--- | :--- | :--- |
| **1. Pool & Claims** | Outer physical capacity (`total`, `available`, `medium`) + inner `shared[]` / `pools[]` claims (`used`, `limit`, `consumer`) preventing double-counting | `memory` (DRAM, discrete VRAM, unified, `zram`, GPU shared apertures), `storage` (disks -> volumes/subvols), `power` |
| **2. Topology & Bindings** | Physical/bus graph (`port`, `bus`) + driver `binding` (`bound`, `degraded`, `unbound`) + cross-domain `exports[]` | `devices` (unified cross-OS Device Manager), `ports` (`usb-c` multi-bus correlation), `ui/displays`, `net/interfaces` |
| **3. Lifecycle Entities** | Named state machines (`id`, `status`, `healthy`, `flapping`, `autostart`) + uniform outcome verbs (`start`, `stop`, `restart`) | `services` (`systemd`, `OpenRC`, `runit`, Win32 `SCM`), `processes`, `containers`, `scheduled_tasks` |
| **4. Signals & Streams** | Windowed utilization & stall saturation (`0.0..1.0`) + dimensional event records | `metrics` (compute/memory/IO/network saturation without raw-counter two-turn math), `events` |

### 4.5 Three-Stage Normalization & Transactional Mutation Protocol
Adapters (`L`, `W`) never format strings or invent JSON keys:
1. **Stage 1 — Raw Adapter Atoms:** Platform crates populate strict Rust structs/enums (`PortFamily::Usb`, `PortForm::C`, `speed_mbps: 480`, `max_speed_mbps: Some(10000)`), dumpable via `s2 debug dump-atoms --redact` as portable hardware test fixtures.
2. **Stage 2 — Agnostic Constructor & Pure Synthesis (`s2-core`):** Validates cross-field invariants and deterministically computes synthetic handles at construction time (`.port.connector`, `.bus.bottlenecked`, `.exposure`, `.usage_ratio`, `.flapping`).
3. **Stage 3 — Conformance & Transactional Mutations (`s2-conformance`):** Enforces referential integrity across `exports[]` pointers and governs mutations via a strict 3-step contract:
   * **`plan` (`--dry-run`):** Reports the exact native mechanism resolved (e.g., `backend: linux/hyprpaper` or `backend: windows/idesktopwallpaper`), required privileges, and reversible pre-state.
   * **`converge`:** Pre-registers the post-condition event stream before mutating state and awaits convergence (`within <dur>`), emitting a structured receipt (with pre-state/undo metadata).
   * **`fail-closed`:** If a bespoke host configuration cannot be mutated safely (e.g., hand-rolled `/etc/nftables.conf`), $S^2$ never hacks text files blindly—it returns `UnsupportedBackend { inspect }` so the operator or agent can inspect natively.

### 4.6 Dual Agent Harness: Direct CLI + 2-Tool `s2 mcp`
* **Shell-Enabled Agents:** Invoke `s2` directly in `bash` or `pwsh` with zero upfront schema tax.
* **Sandboxed / GUI Agents:** Run `s2 mcp` over `stdio`, exposing **only two tools** (`s2_discover` wrapping `describe`/`ask`, and `s2_exec` accepting either Shell-Native LINQ or JSON/BSON AST plans—total schema `<250 tokens`), delivering the entire cross-OS plane at ~1/30th the context cost of traditional multi-tool MCP servers.

---

## 5. Red-Team Audit: Hard Questions & Architectural Answers

| Red-Team Challenge | Architectural Resolution in $S^2$ |
| :--- | :--- |
| **1. "Doesn't an OS operational plane require a privileged root God-daemon (re-creating Docker-socket / PID-1 bloat)?"** | **No.** `s2` is pure, stateless userland execution like `git` or `ip`. Privilege separation, blind key signing (`ssh-agent`/`keyctl`), read-only telemetry sockets, and mDNS discovery (`Koi`) are already solved by orthogonal OS primitives. `s2` runs under the caller's UID/token and composes with existing OS handles. |
| **2. "What stops a malicious third-party plugin or LAN peer from poisoning `s2 ask` with prompt-injected commands?"** | **Strict AST Templates & Trust Tiers.** Provider manifests cannot emit free-form prose instructions or multi-clause `then` chains. Every advertised template is parsed and validated as a single-domain AST node tagged by trust tier (`system`, `user`, `peer`). |
| **3. "Won't parallel scatter-gather across adapters wake sleeping SATA disks, `D3cold` GPUs, and USB phones?"** | **Cold Discovery vs. Live Execution.** `s2 describe` and `s2 ask` are strictly inert—reading compiled-in schema metadata and passive capability state with zero device I/O. Physical probes only run when a user or agent explicitly queries or mutates that target domain. |
| **4. "Doesn't supporting mutations like `wallpaper` or `firewall` require 6–8 backends on Linux plus Win32 plumbing?"** | **Yes—and Absorbing That Entropy Is the Point.** Irreducible OS fragmentation never disappears; concentrating those backends once behind `s2-adapter-{linux,windows}` (with post-condition verification and fail-closed `inspect` escape hatches) spares every user, bar script, and LLM from re-implementing them badly. |
| **5. "Won't shell metacharacters break LINQ queries across `bash`, `zsh`, and Windows PowerShell?"** | **Solved by Shell-Native LINQ & Path Targets.** Uniform paths (`lan/all` instead of `@lan`), keyword connectors (`then`, `also` instead of stripped commas), and word-operator LINQ (`where`, `having`, `ge`, `and`) pass identically through `bash`, `zsh`, `fish`, `pwsh` 7, `powershell.exe` 5.1, and `cmd.exe` with zero quotes. |
| **6. "Who supervises 24/7 standing `watch` reflexes if `s2` has no daemon, and how is `lan/*` remote execution secured?"** | **Reuse Hardened OS Primitives.** Interactive watches live with the caller's process (ideal for status bars/TUIs); persistent reflexes compile down to standard OS service units (`systemd --user`, `OpenRC`, Win32/Task Scheduler) running `s2 watch` with circuit-breaker ceilings. Cross-node `lan/*` telemetry uses mTLS (`Koi` / `linqr-wire`), while remote mutations tunnel over SSH/native principals. |
| **7. "Does this beat a directory of 30 JSON-emitting shell scripts + `SKILL.md` by 10x, or only 1.3x?"** | **10x across five axes shell scripts cannot touch:** (1) Native single-binary `Linux` + `Windows` execution without bash/PowerShell forks, (2) Zero-hallucination `s2 describe` static type checking, (3) Whole-batch pre-flight verification before step 1 mutates state, (4) Zero-race mutation-to-stream convergence receipts, and (5) Federated `LinqR` pushdown across `lan/*` and tethered devices. |
| **8. "What about the `$PATH` binary collision with `s2-streamstore` (`s2-cli`)?"** | **Decouple Brand from Binary Fallback.** Keep **$S^2$ (Semantic Substrate)** as the spec/workspace brand (`s2-spec`, `s2-core`, `s2-adapter-{linux,windows}`), and ship **`s2s`** as the guaranteed collision-free binary alongside a conflict-aware **`s2`** alias/binary strategy. |

---

## 6. Strategic Opportunities

1. **Making Small Local Models (3B–8B) Viable Sysadmins ("$S^2$-Bench"):**  
   Small on-device models drown in OS flag entropy. By shifting dialect mechanics into `s2-adapter-*` and schema lookup into `s2 describe` + `s2 ask`, a local 3B–8B model can reliably diagnose and operate both Windows and Linux hosts. Launching alongside **"$S^2$-Bench"** (25 real cross-OS tasks comparing Raw Shell vs. Multi-Tool MCP vs. $S^2$ on accuracy, wall-clock latency, and tokens across frontier and 4B/8B models) provides an unmistakable empirical proof point.

2. **Instant Viral Human Hook (`s2 this` / `s2 doctor`):**  
   Surface synthetic cross-domain hardware and OS insights within 10 seconds of installation that no single existing CLI reveals: *"10 Gbps USB-C SSD on port 2 is bottlenecked by a USB 2.0 cable (480 Mbps); service `caddy` flapped 3x in 10m; `0.0.0.0:5432` is LAN-exposed with no active packet filter; memory stall pressure is 0.78."*

3. **Universal Reactive Backend for Desktop Status Bars & Widgets:**  
   Desktop customization ecosystems (`Waybar`, `Quickshell`, `AGS` on Linux; `Yasb`, `Zebar` on Windows; `SketchyBar` later on macOS) currently rely on dozens of CPU-waking polling scripts. Because `s2 this watch ...` streams event-driven NDJSON directly off kernel notifications (`udev`/netlink, Win32/ETW) with zero polling overhead, $S^2$ becomes the universal reactive backend for dotfiles and desktop shells—driving grassroots human adoption.

4. **`s2-core` + Adapters as the "Next-Gen `sysinfo` Crate" for Rust:**  
   Exposing `s2-spec` and `s2-adapter-{linux,windows}` as clean, Sans-CLI library crates lets Rust TUIs, game launchers, distributed build tools, and local AI runners (checking *true* available discrete VRAM and shared GPU apertures) embed $S^2$ directly—turning external Rust developers into force-multiplying adapter contributors.

5. **Edge Pushdown of "Standing Reflexes" (100x–1,000x Inference & Wakeup Savings):**  
   Instead of waking a cloud model or sleeping LAN GPU every 30 seconds to check health, an agent compiles its reasoning into a deterministic `LinqR` stream reflex (`watch metrics, services where ... -> local mitigation -> escalate only if post-condition fails`) running in ~3 MB of RAM at native Rust speed. The LLM becomes the **compiler of reflexes and exception handler**, never the polling loop.

6. **Zero-Stack Fleet Database & Local AI Placement Oracle Over `lan/*`:**  
   Combining normalized schemas with `linqr-wire` and mDNS/certmesh discovery (`Koi`) turns a mixed Windows + Linux homelab or edge cluster into a live, queryable state space in `<30 ms`—answering placement questions like *"Which quiet node on `lan/all` has >= 8 GB free VRAM, AC power, and no thermal throttling?"* without Prometheus, Consul, or Ansible.

7. **Built-In Post-Condition Receipts & Coding-Agent "Blast-Radius Diffs":**  
   `then watch ... within 5s` eliminates silent exit-0 service failures, while `s2 this snapshot` / `s2 this diff <snap>` gives autonomous coding agent harnesses an instant semantic audit of every port, process, service, pool claim, or permission an agent session altered on the host.

8. **Causal "Flight Blackbox" (`linqr-sqlite`) & Portable `.s2` Runbooks:**  
   An optional 16–32 MB `linqr-sqlite` ring buffer records structural state transitions for causal time-travel queries (*"What changed on `this` in the 60s before `net/eth0` dropped?"*), while genericized `.s2` runbooks (`diagnose-usb-bottleneck.s2`, `reclaim-storage.s2`) execute portably across Windows, Alpine, and Arch/CachyOS.

9. **The Path from $S^2$-Ready to $S^2$-Native ("Stones"):**  
   * **Phase 1 ($S^2$-Ready):** Single binary drops onto existing Windows and Linux machines today, absorbing legacy dialects via `W` and `L` adapters (leveraging `systemd` Varlink where present on modern Linux).
   * **Phase 2 ($S^2$-Native):** Minimalist appliance and edge OS images ("Stones") expose native IPC/Varlink sockets mapping 1:1 to `s2-spec` contracts.

---

## 7. v0.1 Execution Milestone ("Node Zero": Windows + Linux)

To prove the architecture end-to-end on real physical hardware without boiling the ocean:

* **Workspace Spine (`sylin-org/s2`):**
  * `s2-spec` + `s2-derive`: The 4 core archetype structs, `#[derive(S2Resource)]` compile-time schema descriptors (powering `describe`, literal coercion, and completions), `Atoms -> Record` synthesis rules, and capability facet registry.
  * `s2-lexer` + `s2-engine`: Uniform path target parser (`this`, `usb/...`, `lan/...`), `then`/`also` batch planner, and **Shell-Native LINQ -> `LinqR`** translator + JSON/BSON wire AST bridge.
  * `s2-discover`: Inert `s2 describe` engine + `s2 ask` (synonym-enriched BM25/FST baseline + feature-gated `ese` / `Model2Vec` static embeddings).
  * `s2-adapter-linux` & `s2-adapter-windows`: Native Rust implementations (`procfs`/`sysfs`/`netlink`/`udev`/Varlink on Linux; `windows-rs` SCM/`SetupAPI`/`UcmCx`/ETW/Desktop APIs on Windows) + `s2-conformance` & `dump-atoms` hardware snapshot replay.
  * `s2-cli` (`s2` / `s2s`): Human TTY tables, `doctor` anomaly callouts, NDJSON streaming pipes, shell completions, and `s2 mcp` 2-tool `stdio` mode.
* **Initial Domains:** `this` + `doctor` (host rollup & synthetic anomalies), `memory`, `storage`, `devices` (PCI + USB/Type-C bottleneck detection), `user/permissions`, `services`, `processes`, `metrics`, and `ui/wallpaper` (proving multi-backend desktop intent across Linux compositors + Windows).
* **Real-Hardware Validation & "$S^2$-Bench" v0.1:** Validate live across a **Windows workstation**, a Wayland thin client (**HP t630** on CachyOS `systemd`), and a stripped headless node (**Wyse 5070** / `aarch64` on Alpine `OpenRC`)—benchmarking **task accuracy, wall-clock latency, and token consumption** for both a frontier model and a local 4B–8B model executing cross-OS tasks via `s2` (`describe`/`ask` + Shell-Native LINQ) versus raw `bash`/`pwsh`.
