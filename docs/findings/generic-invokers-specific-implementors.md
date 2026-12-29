# Generic invokers, specific implementors

**Architectural assessment of Semantic Substrate (S²)** · [09e8f46c7515c44333363aa52dd028e3af44c5a0](https://github.com/sylin-org/s2/tree/09e8f46c7515c44333363aa52dd028e3af44c5a0) · main · workspace 0.5.0 · 28 December 2026

[1 Executive assessment](#executive) · [2 Current architecture](#current) · [Execution traces](#traces) · [3 Findings](#findings) · [4 Parity](#parity) · [5 Consolidation](#consolidation) · [History and change scenarios](#history) · [6 Target](#target) · [7 Decisions](#decisions) · [8 Enforcement and probes](#tests) · [9 Roadmap](#roadmap) · [Implementation progress](#progress) · [10 Preserve](#preserve) · [11 Open questions](#limits)

<a id="executive"></a>
## 1. Executive assessment

**Keep the crate structure. Move decisions about completion, evidence and effects to the owners of the operations.** S² has a strong model for naming resources, applying scoped queries and sharing expensive work. Its weakest boundary is the return trip from a native operation. A provider can return a receipt, the engine can wrap it in a successful response, and the Console can show success even when the operation required elevation. Other paths lose evidence before they reach the engine.

The [27 findings](#findings) include these results from [isolated tests](#tests).

* One failed process read turned a one-process baseline into one reported removal with coverage still `Available`. A CPU usage read and a storage summary each acquired six ancillary inventories. [A09](#a09) · [A10](#a10)
* A synchronous MCP batch called the simulated session lock, then returned only an unsupported-watch error. A fleet call with zero replies and one failed destination reported `action_failed() == false`. [A01](#a01) · [A03](#a03)
* A display subscriber could attach to an already terminated producer. A retained handle from update A could turn completed update B into a failed job. [A06](#a06) · [A13](#a13)
* The policy editor calculated Mesh for a composite audio read that Rust limited to Local. This is an operator feedback problem. The engine still decides access. [A15](#a15)

**First protect users from false claims and unintended work.** Reject infeasible batches before invoking providers. Require fresh proof of service convergence. Preserve unknown observations and requested update scope. Fix producer and job ownership. Then extract one shared service workflow and one update planner, using the power-policy transaction as precedent. Avoid a universal operation framework. A reversible settings change, a scheduled reboot, a watch and an OS update have materially different completion and recovery rules.

Sustainability is good for adding probes behind existing facts and poor for adding product semantics inside the current adapter methods. A compositor already fits largely within three Linux modules. Changing what “updated” means spans three workers, their receipt builders, two receipt families, fleet reduction and multiple renderers. The highest return comes from letting providers report **what they attempted and observed**, and having the domain decide **what S² may claim**.

<a id="current"></a>
## 2. Current architecture

### Evidence and scope

The initial worktree was clean. I examined the tracked tree, the design [RFC](../../s2_semantic_substrate_rfc.md), [vision](../../VISION.md), [contribution rules](../../CONTRIBUTING.md), [agent constraints](../../AGENTS.md), [security contract](../../SECURITY.md), [handover](../../CONTINUATION.md), [resource standard](../namespaces/STANDARD.md), [manifest](../namespaces/MANIFEST.md), [adapter playbook](../adapters/ADAPTER_PLAYBOOK.md), [LinqR boundaries](../epics/linqr-native-execution.md), DDD and coherence epics, implementation, tests, packaging and Git history. Current source wins when these disagree. [Probe results and verification](#tests) distinguish observed behavior from static analysis. This assessment used source inspection and isolated evidence. No deployment or live mutation exercise was performed.

Source links use **S** spec, **E** engine, **M** media, **F** fleet, **C** CLI, **H** HTTP server, **U** browser, **L** Linux, **B** FreeBSD and **W** Windows. The line links in the original assessment point to the pinned source on GitHub. The progress log links to the current files in this checkout. All counts and line numbers refer to the pinned revision.

### Components and dependency direction

The [workspace manifest](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/Cargo.toml#L1-L53) sets Rust 1.92, Edition 2024, LinqR 0.3.1 and koi-wire 2.2.0. A physical line count of Rust files under each crate includes tests and comments. It measures review surface. The two shared test files directly in `crates/` are outside the counts.

| Crate | Rust files / lines | Ownership and principal dependencies |
|---|---:|---|
| s2-spec | 57 / 13,939 | Typed atoms, resource declarations, selectors, schema, permits, policies, receipts, impact, discovery and workload vocabulary. LinqR, wire, codec, serde and thiserror. Also owns paths and policy file I/O. |
| s2-engine | 69 / 32,971 | Parser, queries, contexts, native and fleet ports, MCP semantics, evidence, watches, jobs, rules. Depends on spec, optional media, optional LinqR SQLite, Tokio and tracing. Fleet execution is feature gated. |
| s2-media | 41 / 16,467 | Graph lowering, DSP, capture, sharing, sessions, muxing, FFmpeg subprocesses. Depends on spec, LinqR stream, fs and wire, no engine dependency. |
| s2-adapter-linux | 65 / 34,424 | procfs, sysfs, init systems, seats, portals, audio, packages and native helpers. Implements engine and media ports. |
| s2-adapter-freebsd | 41 / 11,688 | sysctl, ZFS, GEOM, rc.d, daemon, OSS, pkg and OS update tracks. Depends on spec, engine, media, serde, serde_json and Tokio. |
| s2-adapter-windows | 46 / 24,353 | SCM, COM, DXGI, WASAPI, Media Foundation, registry, tasks, local IPC. Win32 dependencies target gated. |
| s2-fleet | 17 / 6,705 | Implements engine FleetProvider. mDNS, Koi, Hyper client, membership, transport and discovery. Windows IPC dependency is target gated. |
| s2-web | 12 / 9,909 | Axum routing, authentication, negotiation, streams, member listener, embedded UI. Uses engine, fleet, spec, Koi and Windows IPC where applicable. |
| s2-cli | 24 / 12,788 | Binary composition, local files and terminal, setup, startup, Koi session, server, journal, logs and MCP stdio. Selects the target adapter at compile time. |

```text
compile-time dependencies (arrows point to dependencies)

 CLI ──► web, fleet, engine, spec, target OS adapter
 web ──► fleet, engine, spec
 fleet ──► engine, spec
 web and fleet ──► Windows adapter for native IPC on Windows

 OS adapters ──► engine, spec
 Linux and FreeBSD adapters ──► media
 engine ──► spec, media (optional)
 media ──► spec
```

The embedded Console is a separate maintenance surface within web. The 15,972-line [app.js](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L8-L32) manages seven views, DOM construction, client state, polling and stream lifetimes. It owns presentation. It also recomputes some policy and action decisions, discussed in A03 and A15. The engine has no dependency on concrete OS crates or the fleet implementation. [E/adapter/platform:27-47](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/platform.rs#L27-L47) composes ten traits via a blanket implementation plus `MediaAdapter` under the media feature. Counting declared functions in the ten platform trait files gives **53 methods, 10 required**, excluding media. The default methods vary from explicit unavailability to fallback computation, sleeping, empty data and absence. One fixture implementing every method does not exercise the defaults. [E/adapter/telemetry:4-44](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/telemetry.rs#L4-L44) shows how a narrower audit consumer can coexist with this composition.

### Runtime ownership

```text
 local CLI ── tokens, stdin, files ───────┐
 stdio MCP ─┐                             │
 HTTP MCP ──┴─ shared JSON-RPC dispatcher ├─► scoped S2Engine
 browser / client ─► Axum ─► cmd or v2 ──┘      ├─ Catalog + policy + LinqR
 local setup / startup ─► CLI plans             ├─ context ─► native adapter
                                                ├─ watch ─► sampler / media hub
                                                └─ fleet ─► self or peer ─► remote engine
 receipts / rows / errors / events ◄─ transport framing and client rendering
```

[C/main:42-125](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/main.rs#L42-L125) selects a platform and distinguishes process lifetime. [C/main:285-311](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/main.rs#L285-L311) chooses foreground actions for one-shot execution. The server can retain background jobs. [E/lib:274-374](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L274-L374) clones a scoped view with caller ring and read-only state over shared resources. Policy is shared behind a lock. Safety lock and startup clamp belong to the HTTP application. Local, verified Mesh, unverified LAN and Off are different authority levels. [H/auth:123-264](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/auth.rs#L123-L264) handles browser origin, host and connection context. [H/member:176-236](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/member.rs#L176-L236) binds authenticated member handoff. [F/member:259-354](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/member.rs#L259-L354) checks the peer route and identity. A card or supplied header is insufficient. General POST and structured reads share [H/routes/query:522-600](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/query.rs#L522-L600). [H/lib:71-94](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/lib.rs#L71-L94) registers the ancillary surfaces. [C/mcp:18-68](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/mcp.rs#L18-L68) and [H/routes/mod:25-54](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/mod.rs#L25-L54) converge at [E/mcp:26-74](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/mcp.rs#L26-L74).

The table maps the ten ownership questions. **Decision** includes interpretation and planning, **gate** includes permission and support, **owner** includes acquisition, execution and state, **completion** includes result checks, failures, cleanup and publication. The common front door above applies unless a row says otherwise.

| Subsystem and invoker | Decision | Gate | Owner | Completion and output |
|---|---|---|---|---|
| Host, doctor, explain, card, snapshot | [E/context/host:4-40](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/host.rs#L4-L40) and [E/doctor_exec:16-51](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/doctor_exec.rs#L16-L51) | Resource or command checks, native facts and audit probes | [E/adapter/audit:477-578](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/audit.rs#L477-L578) collects five domains, engine assembles projections, snapshot owns an optional file | Rules and coverage drive findings. Engine enriches routes, returns reports or file errors. Snapshot and cache survive exit. |
| Compute, storage, device, network | [E/context/compute:13-70](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/compute.rs#L13-L70), [E/context/storage:13-37](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/storage.rs#L13-L37), [E/context/device:18-48](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/device.rs#L18-L48), [E/context/network:15-39](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/network.rs#L15-L39) | Catalog, source policy and row permit, OS measurement support | Adapter holds hardware handles and samplers. Context joins exports, selects pools, sockets or peers | LinqR answers, context emits rows, counts or evidence. Native handles stay with adapter. |
| Runtime | [E/context/runtime:4-118](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/runtime.rs#L4-L118) | Per-resource grants, second source for joins, native service/session/supervisor support | Adapter reads, plans, controls and polls. OS owns service state and native restart | Receipts plus horizontal routes, explicit adapter errors. Delayed restart transfers control to supervisor. |
| Power and diagnostics | [E/context/power:4-126](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/power.rs#L4-L126), [E/readiness:36-130](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/readiness.rs#L36-L130) | Secret sources, action policy, native support and elevation | Adapter holds scheduler, engine owns WoL cache and policy transaction, native provider owns settings | Verified restore, scheduled dispatch, packet send or observation, each with different proof. |
| Packages and updates | [E/context/packages:4-99](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/packages.rs#L4-L99), [E/suggestions:40-95](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/suggestions.rs#L40-L95) | Live suggestion selection, manager availability, privilege | Adapter plans steps and owns manager instance, [E/operator:437-563](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/operator.rs#L437-L563) runs jobs | Bounded log count, receipt and status snapshot. Worker completes independently in server mode. No durable job ledger here. |
| Desktop and media | [E/context/desktop:4-105](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/desktop.rs#L4-L105), [E/lib:467-490](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L467-L490) | Device selection, grants for sources and controls, sessions and codecs | OS owns capture and control handles, media owns graph, queues and weakly shared workers | Raw or encoded frames, stream errors and receipts. Subscription drop initiates teardown. |
| Meta, discovery and watches | [E/context/meta:59-123](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/meta.rs#L59-L123), [E/watch/mod:384-470](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/mod.rs#L384-L470) | Provider declarations, setup, policy, per-caller schema | Engine owns evidence history, grouped sampling, per-subscriber selection and transitions | LinqR reconciles complete snapshots. Native invalidations cause reads. Cancellation releases leases. |
| Fleet and workload | [E/fleet_exec:29-176](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/fleet_exec.rs#L29-L176), [E/workload_exec:77-150](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/workload_exec.rs#L77-L150) | Roster and peer policy, scope, card quality, required evidence | [F/fanout:171-346](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/fanout.rs#L171-L346) resolves targets, engine owns ordered result slots, peer owns native work | Host failures, skips, aggregates and recommendations. Client bounds I/O. Registration and discovery shut down independently. |
| Configuration and observation history | [H/routes/meta:269-417](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/meta.rs#L269-L417), [C/journal:111-173](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/journal.rs#L111-L173) | Local editor, optional watcher and history feature, caller permits on reads | [S/directories:4-39](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/directories.rs#L4-L39) picks state/log paths. Engine owns policy and archive, CLI owns recorder | Policy warnings, epoch changes, transactional journal and retention. Optional server event logs use [C/logs:79-137](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/logs.rs#L79-L137). |
| Setup, install, run and remove | [C/setup:185-300](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/setup.rs#L185-L300), [C/startup:208-417](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/startup.rs#L208-L417) | CLI consent, native elevation and managed-file checks | CLI chooses startup unit, OS runs it. [C/koi_lifecycle:20-90](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/koi_lifecycle.rs#L20-L90) owns session maintenance | Setup rechecks. Startup checks tool exits and manages units. Koi and mDNS registrations have shutdown paths. |
| Distribution and tests | [CI](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/.github/workflows/ci.yml#L10-L51), [release](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/.github/workflows/release.yml#L14-L196) | Locked dependencies, release checks and registry gates | Local or CI cross-build, staged Cargo packages, pinned npm launcher, Guix definition | Checksums, release verification, registry checks. Local install scripts copy the binary and adjust PATH independently of managed startup. |

**Operational constraints.** Keep unsafe code confined to reviewed Windows seams, preserve cross-platform fixture compilation, no new media libraries or mandatory SQLite, no CDN or HTML string injection. Demand-start capture and encoding, bounded work, no grants shared through sampling, strictest input for composed streams, secret defaults for screen, microphone, clipboard and files. Use canonical resources and v2 typed reads, no retired aliases. Build locally or in CI. Native tests require the matching artifact and explicit lab scope. Hardware names, real captures and credentials stay out of evidence. The original RFC describes aspirations, including causal batches, that require validation against the current paths.

<a id="traces"></a>
### Execution traces

These traces follow interpretation through publication. Unless a persistent object is named, state is request-local. Scope, policy and support are separate decisions. A missing provider may legitimately fail after syntax and authorization succeed.

1. **Process query with a socket condition.** [C/exec:315-395](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/exec.rs#L315-L395) parses once for ordinary execution. HTTP authenticates and negotiates formatting, MCP checks tool shape. Shell sugar uses the epoch-scoped codec in [E/linq_parser/shell_sugar:1-20](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/linq_parser/shell_sugar.rs#L1-L20). Structured reads verify version and selector at [S/fleet_query:138-163](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/fleet_query.rs#L138-L163) and [E/context/mod:714-752](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/mod.rs#L714-L752). Both arrive at `execute` ([E/context/mod:499-581](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/mod.rs#L499-L581)), which reconstructs the selector, resolves the node and checks policy. [E/context/runtime:77-107](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/runtime.rs#L77-L107) reads processes, checks the socket source for the join, then acquires sockets. [E/context/mod:270-360](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/mod.rs#L270-L360) applies scoped LinqR compilation, limits and correlation. Invalid fields or excessive joins return errors, sometimes after primary collection. Results reach [E/lib:552-584](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L552-L584) or the transport renderer. No cursor or grant becomes a global data cache.
2. **Health, placement and drift.** `doctor` reaches `system.host.audit`. Facts are mandatory, five acquisitions independently record evidence or gaps. [E/adapter/audit:126-151](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/audit.rs#L126-L151) derives the shared verdict. [E/readiness:264-452](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/readiness.rs#L264-L452) distinguishes sleep locks, continuity and wake evidence. Workload execution checks candidates, gathers local or peer observations and returns reasons. A file snapshot instead serializes totals, socket labels, service statuses, PID names and anomaly keys. [E/doctor_exec:619-652](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/doctor_exec.rs#L619-L652) writes JSON or reads the baseline, captures again and invokes [S/context/host/model:483-564](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/host/model.rs#L483-L564). A bad file errors. A failed observation can look like drift. Nothing rolls a baseline forward automatically.
3. **Service restart.** [E/linq_parser/namespace:315-352](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/linq_parser/namespace.rs#L315-L352) extracts dry-run and commit mode. The engine checks read for preview or run for live operations. [E/context/runtime:254-269](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/runtime.rs#L254-L269) validates the key, action and empty argument list. Each OS resolves a service and builds impact using [S/impact:185-353](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/impact.rs#L185-L353). A dry run returns predicted effects. Native control and readback differ [below](#a04). The engine appends horizontal routes at [E/doctor_exec:561-617](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/doctor_exec.rs#L561-L617). The OS retains the service, helper processes and handles are provider-owned. A timeout is a receipt even when the request transported successfully.
4. **Settings, scheduled power and wake.** `set power.policy awake` defaults to preview. [E/context/power:4-39](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/power.rs#L4-L39) and [E/power_policy:14-55](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/power_policy.rs#L14-L55) parse intent, the provider supplies observations and configuration. [E/power_policy:150-275](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/power_policy.rs#L150-L275) checks privilege, locks live changes, validates checkpoint identity, rejects conflicts, saves prior settings, configures, verifies and rolls back with verification. Restore removes the checkpoint after success. By contrast a scheduled power action goes through [E/operator:260-345](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/operator.rs#L260-L345) with replace/cancel semantics. Delay zero or foreground waits for dispatch. Background failure goes to stderr. Wake resolves a MAC or cached host, previews or sends UDP and cannot prove boot ([E/context/power:319-412](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/power.rs#L319-L412)).
5. **Suggested package and whole-system update.** [E/suggestions:9-95](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/suggestions.rs#L9-L95) resolves eligible unique IDs against fresh host data and rechecks after an applied install. Direct package operations pass action and tokens to each adapter. For an update, [S/context/packages/model:207-251](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/packages/model.rs#L207-L251) parses scope/reboot, then adapter code resolves managers, plans, checks elevation and submits to `UpdateJobManager`. A concurrent job can yield `already_running`. Foreground execution returns the final snapshot, background execution returns enrollment. [U/app:4061-4104](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L4061-L4104) polls every 2.5 seconds while viewing an active job and stops on navigation. A process restart loses this manager's state. Native changes can survive it.
6. **Endpoint control, clipboard and hostname.** CLI blob handling reads files or stdin in [C/exec:83-238](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/exec.rs#L83-L238). The write enters the same resource path. [E/context/desktop:344-400](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/desktop.rs#L344-L400) selects one direction-specific endpoint, binds the key, validates references, sends tokens or bytes to native dispatch and retags the receipt. An ambiguous endpoint fails. Providers re-resolve native devices and parse values. Hostname goes via that same desktop port even though the owner is Host. Linux persists according to init/distro, FreeBSD uses hostname and sysrc, Windows can require reboot. No general rollback is implied.
7. **Inventory watch and event loss.** A watch becomes a `WatchSpec`. [E/watch/inventory:115-162](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/inventory.rs#L115-L162) checks read and stream sources and prepares a permit. A subscription joins a group or owns a private reader. [E/watch/inventory:599-775](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/inventory.rs#L599-L775) runs blocking observation away from async polling, refreshes a bounded keyed view with complete input and routes changes. OS waits are sliced to 250 ms. [E/watch/events:390-447](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/events.rs#L390-L447) resets views on lag and uses a timer when native notifications end. Selection, deadlines and event limits belong to the subscriber. Dropping the final lease aborts the sampler ([E/watch/inventory:480-505](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/inventory.rs#L480-L505)). In-flight blocking calls must still return. CLI frames NDJSON or binary, HTTP can use SSE or binary. A synchronous MCP call returns guidance.
8. **Composed screen and sound stream.** [E/linq_parser/pipeline_parse:525-598](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/linq_parser/pipeline_parse.rs#L525-L598) parses sources and up to eight passes. [M/graph/lower:49-190](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/graph/lower.rs#L49-L190) lowers to ports and nodes, [M/graph/ir:369-477](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/graph/ir.rs#L369-L477) checks topology and identifies policy targets. The scoped engine checks all inputs before acquiring a worker. [E/media_controls:22-82](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/media_controls.rs#L22-L82) binds external controls. [M/pipeline/mod:483-556](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/pipeline/mod.rs#L483-L556) isolates finite, limited or controlled work and shares compatible live graphs by serialized key under admission lock. Native sessions feed passes, encoders and the muxer. A joining viewer requests a keyframe. Last drop signals and joins the pipeline. Display-only and analyzed audio paths use separate hubs with different failure lifetimes.
9. **Fleet request and recommendation.** [F/discovery:16-114](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/discovery.rs#L16-L114) merges ambient discovery inputs. Koi reconciliation supplies member evidence. [E/fleet_exec:133-245](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/fleet_exec.rs#L133-L245) selects targets, can prune based on card evidence, executes eligible verified self requests locally and chooses typed remote reads or command forwarding. [F/fanout:288-346](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/fanout.rs#L288-L346) separates verified transport from ambient reads. [F/relay:214-300](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/relay.rs#L214-L300) and [F/member:363-417](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/member.rs#L363-L417) resolve and contact the member without downgrade. [F/http_client:468-525](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/http_client.rs#L468-L525) bounds exchange. The engine keeps ordered replies, skips and failures and optionally combines supported global aggregates. [E/workload_exec:326-401](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/workload_exec.rs#L326-L401) runs its own bounded fan-out. [F/advertise:179-187](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/advertise.rs#L179-L187) and [F/koi/registration:344-365](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/koi/registration.rs#L344-L365) withdraw registrations on shutdown.
10. **Configuration, history and restart.** [S/policy:648-683](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/policy.rs#L648-L683) treats absent policy as default and unreadable/invalid startup state as Local only. Local HTTP edits replace active policy, invalidate transitions and advance the codec epoch. Optional [H/auth:268-342](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/auth.rs#L268-L342) follows file edits, rejects oversize or invalid replacements and retains the last good policy. History is opt-in. [E/history:94-167](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/history.rs#L94-L167) opens typed tables and reconciles retention on reopen. [E/history:199-239](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/history.rs#L199-L239) commits samples and journal together or rolls back. [E/history:295-363](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/history.rs#L295-L363) reapplies authorization to reads. The CLI recorder and log reader have separate lifetimes. The recorder sleeps 300 seconds between periodic captures. [Log tail tests](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/logs.rs#L248-L275) cover rotation and inaccessible destinations. Query traces use a category and label in [the monitored answer path](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/mod.rs#L270-L299). Event and status logs are not a durable, per-action audit trail. A history cap is retention by count, with no secure erasure guarantee.
11. **Provision, upgrade and remove.** [L/setup:71-140](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/setup.rs#L71-L140), [B/setup:199-243](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/setup.rs#L199-L243) and [W/setup:256-323](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/setup.rs#L256-L323) synthesize check items. [C/setup:552-695](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/setup.rs#L552-L695) applies eligible commands after consent and rechecks. Startup uses its own preview and apply flow. [C/startup/unix:70-150](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/startup/unix.rs#L70-L150) stages the running image for protected machine paths. [C/startup:481-652](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/startup.rs#L481-L652) checks managed ownership, writes a staged unit, changes links/cron and invokes tools, or verifies the Windows binary and runs the task plan. Removal sequences disable/stop and managed unit deletion. A NixOS module still needs activation. A later command error stops the sequence without reversing earlier changes. The running server separately discovers its supervisor to request restart. Release upgrade replaces binaries, without an automatic general state migration.

<a id="findings"></a>
## 3. Findings register

**Confidence** is attached to the demonstrated part. Reproduced means isolated execution, source-confirmed means a branch is visible in this revision, inferred means the production consequence depends on conditions not established here. Severity reflects user-visible correctness, recovery and operating cost. High findings can misreport consequential work, discard evidence or leave a consumer waiting. None is rated critical on the available evidence. Probe IDs refer to [section 8](#tests). Each finding names the responsible work package in [section 9](#roadmap).

[Effects A01–03](#a01) · [Mutations A04–08](#a04) · [Observations A09–12](#a09) · [Streaming A13–15](#a13) · [Operations A16–20](#a16) · [Provisioning and simplification A21–23](#a21) · [Provider, fixture and input contracts A24–26](#a24) · [Metrics A27](#a27)

<a id="a01"></a>
### A01 · A batch can act before its result is known to be deliverable

**Execution sequencing · High · Reproduced P1** — CLI, MCP, HTTP and embedding. [E/linq_parser/mod:325-343](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/linq_parser/mod.rs#L325-L343) parses the sequence. [E/lib:820-864](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L820-L864) executes ordinary clauses while accumulating watch placeholders. [E/mcp:449-465](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/mcp.rs#L449-L465) checks policy first but [E/mcp:499-513](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/mcp.rs#L499-L513) rejects watches only after execution. A fake lock was called before the MCP error. [C/exec:697-725](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/exec.rs#L697-L725) opens streams while rendering the already executed results. HTTP checks the top-level response at [H/routes/query:445-447](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/query.rs#L445-L447).

**Cause and impact.** Parsing, admission, execution and publication have different views of a batch. A later error can discard earlier receipts. A watch between two actions is not a synchronization barrier. Retrying a tool error may repeat a change.

**Correction and proof · [WP1](#wp1).** Validate the entire command tree against transport capabilities before any effect. Specify terminal-watch or explicit barrier semantics. Preserve completed steps on execution failure. Assert zero fake calls for rejected trees, including a nested watch, and exact call order for supported sequences.

<a id="a02"></a>
### A02 · Effects are classified independently by transport

**Policy boundary · High · Source-confirmed** — HTTP, MCP, fleet, Rust API. [E/mcp:296-307](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/mcp.rs#L296-L307) and [E/mcp:360-425](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/mcp.rs#L360-L425) walk commands separately for live mutations and source policy. [H/auth:13-31](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/auth.rs#L13-L31) rewrites previews. [F/trust:15-77](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/trust.rs#L15-L77) adds a parser fallback and explicitly classifies a file-producing snapshot as mutating. [E/doctor_exec:619-639](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/doctor_exec.rs#L619-L639) performs the file write. The MCP command policy treats snapshot as a read. [E/context/mod:499-548](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/mod.rs#L499-L548) separately enforces resource authorization and explicit commit consistency.

**Cause and impact.** A command can observe the host and write an artifact. One binary mutation flag cannot express both. The checks serve different purposes, yet each consumer must keep the effect inventory current. This is a contract discrepancy. No remote exploit or effective access path was tested.

**Correction and proof · [WP1](#wp1).** Give the engine an exhaustive effect and source description, including local artifact I/O, scheduling and streaming. Keep caller authentication and transport restrictions at the edge. Test the same classification across transports with synthetic destinations and deny before acquiring any resource. Preserve the engine's execution-time checks.

<a id="a03"></a>
### A03 · Failure can disappear when responses are nested

**Outcome semantics · High · Reproduced P2, UI source-confirmed** — CLI, both MCPs, Console, fleet. [S/receipt:58-91](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/receipt.rs#L58-L91) has typed service outcomes. [S/report:72-89](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/report.rs#L72-L89) uses a string for namespace receipts. [E/lib:244-267](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L244-L267) enumerates failure strings and recurses through fleet replies while ignoring the failure collection. [C/exec:802-814](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/exec.rs#L802-L814) and [E/mcp:499-505](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/mcp.rs#L499-L505) rely on that predicate. [U/app:3913-3942](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L3913-L3942) unwraps transport failures, but [U/app:4331-4346](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L4331-L4346) sets a success tone and “started” title for a returned live receipt. [U/app:7492-7499](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L7492-L7499) counts replies as accepted.

**Cause and impact.** Delivery, enrollment and completion collapse into a Boolean. Zero successful replies can look successful to automation. An elevation receipt or job conflict is not a started job.

**Correction and proof · [WP2](#wp2).** Derive a typed disposition from receipts and a separate aggregate for complete, partial, skipped and failed targets. Preserve all details. Decide partial-read exit semantics explicitly. Test zero replies, mixed decisions, pending reboot, conflicts, unknown outcomes and nested batches across CLI, MCP, HTTP body and UI.

<a id="a04"></a>
### A04 · Service convergence depends on the OS implementation

**Verification and lifecycle · High · Source-confirmed** — all service backends. [L/services:1758-1889](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/services.rs#L1758-L1889) and [B/services:875-996](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/services.rs#L875-L996) compare current state before elevation, then poll up to a nominal three seconds. [W/services:290-335](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/services.rs#L290-L335) reverses that order. [W/services:440-513](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/services.rs#L440-L513) checks restart stop completion but discards the final wait result and substitutes pre-state when final observation fails. [W/services:539-544](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/services.rs#L539-L544) can therefore declare convergence for a previously running service after a failed readback.

**Cause and impact.** `service_verb` returns a complete product receipt. The common impact graph removed one duplication while leaving three independent workflows. Pre-state cannot establish post-state. Native waits and start modes genuinely differ.

**Correction and proof · [WP3](#wp3).** Require fresh evidence for success immediately, then share sequencing, deadlines, no-op precedence and receipt construction. Simulate up → stopped → start accepted → read failed, missing service mid-wait, disabled versus manual, non-elevated no-op and restart that never reaches up. Verify native SCM and init behavior separately.

<a id="a05"></a>
### A05 · Update scope and final status are weaker than the request suggests

**Planning and partial failure · High · Source-confirmed** — Linux managers, FreeBSD, Windows. [S/context/packages:60-62](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/packages.rs#L60-L62) exposes a scoped operation. [L/packages:2541-2606](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/packages.rs#L2541-L2606) can turn security scope into ordinary upgrade when a narrower mechanism is absent. [B/packages:968-1009](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/packages.rs#L968-L1009) rejects firmware but includes general pkg upgrade for security. [B/packages:1066-1126](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/packages.rs#L1066-L1126) logs OS failure or absence and can finish successfully. [W/packages:633-646](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/packages.rs#L633-L646) and [W/packages:1325-1438](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/packages.rs#L1325-L1438) use the same USO steps across scopes and fail the job only if no step succeeded and errors exist. [L/packages:2744-2776](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/packages.rs#L2744-L2776) explicitly distinguishes declarative NixOS.

**Cause and impact.** Each backend defines what a scope means and which tasks are mandatory. “Best effort” is intentional in some branches. The ambiguous guarantee is the defect. A broader operation may be attempted or an incomplete update presented as complete. No assertion is made about which updates native tools actually install.

**Correction and proof · [WP4](#wp4).** Define exact, broader, unavailable and optional tracks. Never silently broaden. Derive preview and execution from the same step values and reduce per-track evidence. Test every scope against missing managers, OS track failure after package success, reboot failure, and trigger accepted without completion evidence.

<a id="a06"></a>
### A06 · A job handle can modify another job

**State ownership · High · Reproduced P3** — every consumer of `UpdateJobManager`. [E/operator:350-433](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/operator.rs#L350-L433) updates whichever snapshot is in the shared slot. [E/operator:476-563](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/operator.rs#L476-L563) reserves an atomic flag before publishing the snapshot and gives each worker a cloneable handle to the same storage. A saved handle from A changed completed B to failed. The interval between reservation and publication also permits an old or placeholder busy report.

**Cause and impact.** Single-flight worker admission does not establish write ownership. Normal workers need not retain handles for the API to admit this error. No production race frequency is claimed.

**Correction and proof · [WP4](#wp4).** Issue generation-bound handles, combine admission with snapshot publication and make terminal states immutable. Exercise late progress/log/error, overlapping starts, worker panic, failed spawn and foreground return during subsequent admission.

<a id="a07"></a>
### A07 · Adapters disagree about input and privilege failures

**Validation and failure taxonomy · Medium · Reproduced P4, provider differences source-confirmed** — runtime, power, packages. [E/context/runtime:4-16](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/runtime.rs#L4-L16) ignores extra tokens for lock and restart while [E/context/runtime:254-262](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/runtime.rs#L254-L262) rejects service extras. [E/context/packages:10-29](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/packages.rs#L10-L29) ignores check arguments. [E/context/power:51-68](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/power.rs#L51-L68) ignores cancel arguments. [S/context/packages/model:207-251](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/packages/model.rs#L207-L251) lets the last scope win. [L/power:595-599](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/power.rs#L595-L599) and [W/power:303-307](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/power.rs#L303-L307) return generic errors for insufficient elevation, [B/power:413-436](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/power.rs#L413-L436) builds a receipt. Package providers parse again at [L/packages:1543-1588](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/packages.rs#L1543-L1588), [B/packages:391-446](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/packages.rs#L391-L446) and [W/packages:525-579](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/packages.rs#L525-L579).

**Cause and impact.** Catalog parameters describe intent, callers still send token slices and booleans. A typo can silently change operator intent. Error handling depends on provider and entry point.

**Correction and proof · [WP1](#wp1), [WP2](#wp2).** Bind arity, exclusivity and validated values once, preserve domain-specific checks, and report unmet native privilege consistently. Feed malformed tokens and conflicting scopes through both parsed and directly constructed commands. Count native calls.

<a id="a08"></a>
### A08 · Power scheduling and cancellation have different owners

**Lifecycle and external ownership · Medium · Source-confirmed** — [L/power:601-675](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/power.rs#L601-L675), [B/power:391-463](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/power.rs#L391-L463), [W/power:274-337](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/power.rs#L274-L337) and [E/operator:284-345](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/operator.rs#L284-L345). Linux and Windows also attempt a system shutdown abort. FreeBSD cancels the local scheduler slot. Linux can dispatch suspend directly, bypassing scheduler replacement. Pending state disappears before background execution and dispatch errors are printed.

**Cause and impact.** The action name does not distinguish a job owned by this instance from an OS countdown. Cancellation may affect unrelated work. Once dispatched, absence from the slot does not prove success.

**Correction and proof · [WP5](#wp5).** Separate local cancellation from explicitly requested native abort, centralize replacement rules and expose the last dispatch result. Replay replacement, cancellation at the deadline, direct suspend with pending work and a failed dispatch with a fake clock and executor. Never use real power actions in CI.

<a id="a09"></a>
### A09 · Failed observations turn into measured values or removals

**Evidence integrity · High · Reproduced P5, native cases source-confirmed** — rollup, drift and native endpoint metadata. [E/adapter/audit:477-578](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/audit.rs#L477-L578) retains failure evidence alongside empty vectors. [E/adapter/inventory:3-27](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/inventory.rs#L3-L27), [E/adapter/inventory:84-91](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/inventory.rs#L84-L91) and [E/adapter/inventory:412-471](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/inventory.rs#L412-L471) additionally default a failed process read to empty. [S/context/host/model:455-483](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/host/model.rs#L455-L483) stores no per-source validity for snapshots. `HostDiff::between` compares those collections as complete. [W/audio:240-251](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/audio.rs#L240-L251) and [W/audio:359](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/audio.rs#L359) substitute zero and false on COM read failures. [E/adapter/platform/runtime:6-8](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/platform/runtime.rs#L6-L8) defaults unavailable dependency inspection to a successful empty list.

**Cause and impact.** The value and its coverage travel separately, sometimes in types incapable of expressing unknown. A process outage looked like a removal. Similar false changes are possible for sockets, services or memory. A PID alone also cannot distinguish reuse between samples.

**Correction and proof · [WP6](#wp6).** Immediately refuse an incomplete comparison where the wire cannot express a gap. Carry source validity through aggregates, derive deltas only for comparable observations, and require explicit negative evidence. Test successful-empty versus failed, stale, partial, PID reuse and recovery. Preserve real zero and false.

<a id="a10"></a>
### A10 · Narrow queries collect whole-host data

**Acquisition boundary · High · Reproduced P6** — all platforms. [E/context/compute:35-48](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/compute.rs#L35-L48) and [E/context/storage:29-34](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/storage.rs#L29-L34) use `assemble_this_rollup`. [The report builder](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/meta.rs#L286-L302) also calls `namespace_capabilities()` for each result, which can trigger [task, session and package probes](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/meta.rs#L19-L60). The CPU fields come from `HostFacts` alone ([E/adapter/inventory:59-69](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/inventory.rs#L59-L69)). Each query triggered memory, storage, devices, sockets, services and processes. Only storage needs one of those six.

**Cause and impact.** Reusing a finished report as a fact source couples cheap point reads to unrelated probes and failures. Filtering output is too late to avoid acquisition. These counts measure calls. They establish neither wall time nor disclosure.

**Correction and proof · [WP6](#wp6).** Extract the CPU projection over host facts and the storage reducer over volumes. Use them from both summary and point paths. Derive response metadata from the resolved node and its provider facts, without rebuilding unrelated descriptors. A counting fixture must show zero of those six for CPU and exactly one storage read for storage. Denied sources must see zero calls.

<a id="a11"></a>
### A11 · Discovery can report certainty the sender never provided

**Capability resolution · High · Reproduced P7, pruning path source-confirmed** — mDNS, cards, fleet. [F/card:15-34](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/card.rs#L15-L34) decodes TXT through [S/context/host/model:347-437](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/host/model.rs#L347-L437). Missing coverage defaults to Available, missing anomaly count to zero, missing GPU to “none”, missing VRAM to zero, and health can become OK. [S/fleet_query:273-289](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/fleet_query.rs#L273-L289) interprets that combination as conclusive. [E/fleet_exec:183-190](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/fleet_exec.rs#L183-L190) can skip the host for qualifying queries.

**Cause and impact.** A permissive decoder supplies strong evidence to a conservative optimization. A syntactically sufficient but incomplete card can remove a candidate from consideration. This does not establish how often real peers omit these fields.

**Correction and proof · [WP6](#wp6).** Fail uncertain fields to indeterminate coverage, require explicit current absence before pruning and leave ambient trust unchanged. Round-trip full cards and omit or corrupt each optional field independently. Assert no pruning from absence.

<a id="a12"></a>
### A12 · Display strings and parallel projections decide capability status

**Fragmented authority · Medium · Source-confirmed** — providers, describe, setup, card. [E/context/meta:249-283](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/meta.rs#L249-L283) overlays explicit or inherited descriptors on Catalog nodes. [E/adapter/inventory:164-227](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/inventory.rs#L164-L227) then derives unsupported or session-unavailable from backend fragments and repeats a read check for read-write resources. [E/adapter/inventory:329-359](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/inventory.rs#L329-L359) separately reconciles raw provider descriptors for a Local card. [L/identity:15-23](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/identity.rs#L15-L23) and [L/identity:120-124](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/identity.rs#L120-L124) detect and advertise s6, which [E/adapter/inventory:96-111](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/inventory.rs#L96-L111) maps to unknown by omission. [S/context/meta/capabilities:212-223](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/meta/capabilities.rs#L212-L223) already defines typed precedence.

**Cause and impact.** A label change can change capability status. [Interactive card reads](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/host.rs#L18-L25) pass the current policy. [mDNS refresh](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/serve_cli.rs#L423-L435) and [Koi maintenance](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/koi_lifecycle.rs#L68-L80) call [the default-policy helper](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/inventory.rs#L282-L289). The same source can be interpreted differently across projections. A host advertisement and a caller's grants legitimately differ. Neither should require reconstructing native facts from labels.

**Correction and proof · [WP7](#wp7).** Add typed supervisor and provider evidence to existing descriptors or fact records. Project card tags and caller discovery from those facts separately. Specify whether public tags express installed support or currently usable access, then feed every publisher the corresponding policy explicitly. Rename backend labels in tests without changing status. Exercise absent hardware, unavailable session, missing feature, denied verb and inherited providers.

<a id="a13"></a>
### A13 · Display fan-out can reuse a finished producer

**Resource ownership · High · Reproduced P8** — shared raw display paths. [M/display/capture:40-49](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/display/capture.rs#L40-L49) keeps a sender in the active entry. [M/display/capture:114-131](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/display/capture.rs#L114-L131) reuses any surviving strong entry. [M/display/capture:220-229](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/display/capture.rs#L220-L229) sends a terminal error and exits without retiring that sender. After A received the error, B joined the same entry with an open, empty receiver. [E/watch/media:489-502](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/media.rs#L489-L502) drops its own subscription when it consumes the error, narrowing the window for normal consumers.

**Cause and impact.** The subscriber lifetime is used as producer liveness. A slow consumer can hold an entry open after worker exit. A late subscriber missed the error and may wait until its own timeout.

**Correction and proof · [WP5](#wp5).** Reuse the finished-channel pattern of [M/pipeline/mod:334-375](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/pipeline/mod.rs#L334-L375). Retire a generation on every worker exit, including panic, before reuse. Hold A across failure, join B and require a fresh producer or explicit error. Verify zero active workers after last drop.

<a id="a14"></a>
### A14 · Watch intent is reconstructed incompletely

**Protocol and type design · Medium · Source-confirmed** — CLI, POST guidance, MCP and streams. [E/watch/mod:217-252](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/mod.rs#L217-L252) combines a domain with five optional target variants under default features. [H/routes/watch:22-127](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/watch.rs#L22-L127) reconstructs a URL from a subset, omitting the wire query, temporal rules and pipeline passes. [H/lib:368-389](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/lib.rs#L368-L389) offers it for POST watch requests. [E/mcp:516-546](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/mcp.rs#L516-L546) crafts separate guidance. [M/pipeline/model:252-269](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/pipeline/model.rs#L252-L269) includes passes, hardware and bitrate.

**Cause and impact.** Multiple consumers infer the target and serialize their own approximation. Following a hint can change selection, cadence or media behavior. A malformed multi-target structure is representable even if ordinary parsing never builds one.

**Correction and proof · [WP1](#wp1), [WP7](#wp7).** Normalize to one internal target enum during admission. Reuse an exact renderable intent or give non-executable guidance for lossy or sensitive requests. Reparse every offered URL and compare semantics, including predicates, keys, take/within, passes and file names.

<a id="a15"></a>
### A15 · Policy editing, persistence and subscription lifetimes differ

**Configuration consistency · High · Reproduced P9 for UI, source-confirmed persistence, inferred live-stream impact** — [U/app:10161-10203](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L10161-L10203) and [U/app:10303-10340](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L10303-L10340) calculate a prefix ceiling. [S/policy:351-436](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/policy.rs#L351-L436) also applies template, underlying-source and sensitivity rules. The Settings table calls the simpler calculation at [U/app:10523-10565](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L10523-L10565). [H/routes/meta:397-416](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/meta.rs#L397-L416) publishes in memory before best-effort persistence. [S/policy:685-711](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/policy.rs#L685-L711) writes in place and sets Unix permissions afterwards. [H/routes/meta:161-174](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/meta.rs#L161-L174) skips persistence in test builds. Startup and optional reload use different input bounds. [E/transitions:355-366](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/transitions.rs#L355-L366) checks a generation, while [E/watch/inventory:705-749](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/inventory.rs#L705-L749) samples under prepared state and [E/lib:476-490](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L476-L490) authorizes media at admission.

**Cause and impact.** There is no single commit boundary across UI interpretation, durable configuration and active readers. Failed saves can leave changed runtime state. Concurrent edits can race. The source does not establish a universal midstream revocation guarantee. The UI mismatch does not grant access.

**Correction and proof · [WP7](#wp7).** Return calculated effective values with reasons from Rust. Serialize edits, stage a private replacement, report volatile-only mode explicitly and define revocation for already open streams. Inject failed save, stale concurrent edit, invalid reload, reversion and a policy tightening during quiet and busy subscriptions.

<a id="a16"></a>
### A16 · Desktop dispatch also owns hostname and repeats coercion

**Misplaced ownership · Medium · Source-confirmed** — [E/context/host:35-40](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/host.rs#L35-L40) and [E/context/mod:593-597](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/mod.rs#L593-L597) delegate hostname to [E/adapter/platform/desktop:16-83](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/platform/desktop.rs#L16-L83). Three dispatchers know it ([L/dispatch:26](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/dispatch.rs#L26), [B/desktop:19](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/desktop.rs#L19), [W/desktop:28-29](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/desktop.rs#L28-L29)). [L/hostname:80-165](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/hostname.rs#L80-L165), [B/hostname:78-120](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/hostname.rs#L78-L120) and [W/system_name:49-134](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/system_name.rs#L49-L134) each perform arity, validation, preview and no-op work around the shared validator. [L/audio:56-101](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/audio.rs#L56-L101) and [B/audio:300-334](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/audio.rs#L300-L334) round to hundredths, [W/audio:40-85](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/audio.rs#L40-L85) to thousandths. FreeBSD accepts additional mute words. [L/clock:46](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/clock.rs#L46) and [B/clock:45](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/clock.rs#L45) independently normalize offsets.

**Cause and impact.** A generic namespace port transports strings and finished reports across domain boundaries. The engine already resolves endpoints, yet each adapter must know user syntax. Quantization may be hardware-specific. Accepted vocabulary is a product decision.

**Correction and proof · [WP8](#wp8).** Move hostname to Host. Parse ratio, mute intent and hostname once. Keep device precision, native naming restrictions, session state and reboot requirements native. Test one input corpus, removal between binding and dispatch, and per-provider readback tolerances.

<a id="a17"></a>
### A17 · External command completion has inconsistent bounds

**Resource management · High · Source-confirmed, inherited-pipe delay inferred** — [L/command:11-59](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/command.rs#L11-L59) imports generic process handling from [M/ffmpeg/process:64-137](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/ffmpeg/process.rs#L64-L137). [B/cmd:68-134](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/cmd.rs#L68-L134) and [L/packages:3020-3069](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/packages.rs#L3020-L3069) repeat capture, wait, kill and join. `take(limit)` with ignored read results cannot prove completeness. [W/packages:1506-1524](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/packages.rs#L1506-L1524) reads both streams into unrestricted vectors. [L/packages:3096-3125](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/packages.rs#L3096-L3125) and [B/packages:865-905](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/packages.rs#L865-L905) read unbounded lines. [E/operator:374-390](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/operator.rs#L374-L390) caps the tail at 25 entries, without a byte cap. [C/setup:673-695](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/setup.rs#L673-L695) waits for an interactive shell process.

**Cause and impact.** Deadline, retained bytes and drain completion are separate guarantees. A child exit does not prove inherited pipes reached EOF. A truncated inventory can masquerade as complete. An interactive setup prompt legitimately needs different handling.

**Correction and proof · [WP5](#wp5).** Share a small prepared-command runner for finite probes and streamed logs, with explicit overflow and read failures, byte and line budgets, absolute deadline, cleanup and cancellation. Keep persistent codecs, clipboard daemons and attended setup distinct. Test both pipes saturated, no newline, slow descendant, cancellation, nonzero and accepted provider-specific exits.

<a id="a18"></a>
### A18 · Fleet error kinds are discarded and guessed again

**Protocol mapping · Medium · Source-confirmed** — [F/http_client:264-327](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/http_client.rs#L264-L327) classifies failures. [F/relay:57-97](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/relay.rs#L57-L97) drops the kind on command forwarding but retains it for structured queries. [E/fleet_exec:236-242](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/fleet_exec.rs#L236-L242) reclassifies errors via [E/adapter/fleet:4-44](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/fleet.rs#L4-L44) using message fragments. [M/dsp:772-795](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/dsp.rs#L772-L795) makes a related retry decision from English phrases.

**Cause and impact.** Flattening to `S2Error::Adapter(String)` too early makes formatting changes affect routing of diagnostics and retries. Equal remote errors need not retain equal kinds. Audio retry and fleet delivery need distinct taxonomies.

**Correction and proof · [WP2](#wp2).** Preserve `FleetFailureKind` through both transport methods. Give audio providers an explicit recoverability reason. Change only human-readable text in replay tests and require invariant machine decisions. Never retry a mutation on an alternate route.

<a id="a19"></a>
### A19 · Bounded fan-out and unbounded local batches coexist

**Concurrency · Medium · Source-confirmed** — [E/fleet_exec:245-290](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/fleet_exec.rs#L245-L290) and [E/workload_exec:326-366](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/workload_exec.rs#L326-L366) manually schedule indexed queues. [F/fanout:129-153](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/fanout.rs#L129-L153) has another bounded mapper. [E/lib:865-880](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L865-L880) spawns a scoped thread per concurrent clause, with no local worker cap at that point. [E/linq_parser/mod:403-414](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/linq_parser/mod.rs#L403-L414) splits the batch. This observation does not imply unlimited network request size.

**Cause and impact.** Scheduling and domain reduction are intertwined. Limits, cancellation and panic behavior are maintained separately. Parallel siblings can finish changes even when another error prevents returning their receipts.

**Correction and proof · [WP1](#wp1), [WP9](#wp9).** Bound admitted clauses and concurrent work, preserve input-indexed outcomes, and stop issuing new work on cancellation. Share only the scheduling primitive where equivalent. Test peak concurrency, ordered output, a panicking worker, queued cancellation and nested work without deadlock.

<a id="a20"></a>
### A20 · Cache side effects depend on the response renderer

**Persistence and identity · Medium · Source-confirmed** — [H/routes/query:439-441](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/query.rs#L439-L441) invokes [H/routes/fleet:12-53](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/fleet.rs#L12-L53) after command execution. It harvests NICs from a fleet subtree, whereas [E/context/power:90-98](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/power.rs#L90-L98) emits typed rows for NIC inventory and [E/context/power:112-124](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/power.rs#L112-L124) constructs the power subtree. [E/operator:75-111](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/operator.rs#L75-L111) chooses a NIC. [E/operator:146-155](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/operator.rs#L146-L155) ignores persistence failures. Tests seed the cache directly at [E/tests:5771-5777](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/tests.rs#L5771-L5777) and [H/tests:5398](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/tests.rs#L5398).

**Cause and impact.** A web handler is the producer of shared engine state. A typed row, projection or equivalent non-web command is not the same population path. A hostname and a remembered MAC can outlive the machine association.

**Correction and proof · [WP9](#wp9).** Decide whether learning is an explicit action or an authorized side effect of complete verified observations. Place that decision beside fleet reconciliation. Exclude incomplete or ambiguous identities. Test HTTP, CLI and MCP using a temporary cache, stale replacement, read-only storage and no packet send.

<a id="a21"></a>
### A21 · Startup registration and runtime restart use separate identity tests

**Provisioning and recovery · Medium · Source-confirmed, wrong-target risk inferred** — [C/startup:270-410](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/startup.rs#L270-L410) owns service names, paths, scope and commands. [C/startup:481-525](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/startup.rs#L481-L525) protects managed units. [L/substrate:23-66](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/substrate.rs#L23-L66) tests paths, [B/substrate:14-55](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/substrate.rs#L14-L55) prefers a user script for detection but selects it for execution only when unelevated. [W/substrate:14-61](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/substrate.rs#L14-L61) tries several task names. [L/substrate:124-159](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/substrate.rs#L124-L159) and [W/substrate:99-116](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/substrate.rs#L99-L116) report applied after spawning a helper.

**Cause and impact.** Registration existence is weaker than process ownership. A foreground instance can coexist with a registered service. Acceptance of a helper does not verify the successor is ready. Staged replacement is strong for an individual file, while multi-step activation and removal can stop partway.

**Correction and proof · [WP8](#wp8).** Resolve a typed registration identity and scope through the native provider for both planning and restart. Keep consent in CLI. Return dispatch evidence plus a follow-up readiness check. Test simultaneous scopes, unmanaged files, replacement, missing tools, failure between steps and repeat removal.

<a id="a22"></a>
### A22 · Several representations have outlived their original purpose

**Redundant abstraction · Low · Source-confirmed** — [H/routes/fleet:82-105](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/routes/fleet.rs#L82-L105) has its own base64 implementation despite [M/display:40-69](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/display.rs#L40-L69) and [E/lib:57-61](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L57-L61). `ResourceNode::operation` at [S/catalog:93-102](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/catalog.rs#L93-L102) looks up a subcommand in the first non-apply argument. [S/context/packages:55-62](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/packages.rs#L55-L62) declares operation names already contained in the path. For an install the first argument is normally a package ID. The current explicit-only operations need no preview-default match. This is a latent extension hazard. I did not observe a failed commit.

**Cause and impact.** A second encoder adds maintenance, and two different operation addressing styles share an implicit convention. Extending metadata alone may not produce the expected enforcement.

**Correction and proof · [WP9](#wp9).** Delete the tile encoder after byte equality tests. Distinguish action-on-path from named control subcommand at declaration. Generate positive and negative parser cases for every declared operation. Keep public audit seams that actually narrow substitution requirements.

<a id="a23"></a>
### A23 · Distribution and onboarding describe different baselines

**Release consistency · Low · Source-confirmed** — [packaging guidance](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/packaging/README.md#L1-L6) describes three binaries. [Release workflow](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/.github/workflows/release.yml#L57-L73), [publication validator](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/packaging/publish.py#L16-L20) and [npm target mapping](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/packaging/npm/bin/install.js#L7-L21) include i686 Linux as a fourth. [Handover](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/CONTINUATION.md#L1-L5) and [vision](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/VISION.md#L11-L17) name 0.4.0. [Agent map](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/AGENTS.md#L9-L22) predates some media extraction and dependency changes.

**Cause and impact.** Hand-maintained descriptions trail migrations. The [local builder](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/scripts/build-release.ps1#L21-L49) also defaults to all four targets. Its explicit `linux-i686` selector supports building that target alone. A maintainer can still omit a supported architecture or extend the wrong crate.

**Correction and proof · [WP9](#wp9).** Keep one tested release inventory or verify equivalent lists in place. Make baseline references version-independent where possible. Check staged packages, checksums, architecture mapping and release text together without publishing.

<a id="a24"></a>
### A24 · A read-only provider can be described as writable

**Capability contract · High · Reproduced P10** — [E/context/meta:249-280](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/meta.rs#L249-L280) reconstructs the descriptor from Catalog, copying availability and some item properties but dropping native access. [S/context/meta/descriptors:3-16](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/meta/descriptors.rs#L3-L16) maps a control back to read-write. The probe supplied an explicit read-only clipboard content descriptor and received `Rw Available`. The inherited form also produced the same result. [The spec helper](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/desktop/descriptors.rs#L111-L114) supplies a clipboard root and [the control declaration](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/desktop.rs#L216-L218) inherits from it. This matters for [B/capabilities:180-188](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/capabilities.rs#L180-L188), which narrows native clipboard capabilities to read-only. [B/desktop/adapter:4-19](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/desktop/adapter.rs#L4-L19) provides reads and [B/desktop:71-72](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/desktop.rs#L71-L72) rejects the write.

**Cause and impact.** Static shape, supported verbs and permitted verbs are conflated. A control can exist without a setter. Conversely, a read-only summary root does not imply that every child is read-only. The provider must declare which child operations it implements. The operation is advertised incorrectly. The native provider can still reject the write.

**Correction and proof · [WP7](#wp7).** Intersect declared and provider-supported verbs, then compute caller permission separately per verb. Inherited controls must obtain explicit support evidence for writes. Test exact and inherited read-only providers, a writable provider with policy denial, and a missing device. Verify descriptor, capability row and execution agree.

<a id="a25"></a>
### A25 · The fleet fixture gives two request forms different caller contexts

**Test fidelity · Medium · Source-confirmed** — [E/adapter/fixture_fleet:427-453](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/fixture_fleet.rs#L427-L453) creates an isolated engine for each simulated peer. Command execution uses its default Local, writable context, while the structured request explicitly uses Mesh and read-only. The Local default is set in [E/lib:331-350](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/lib.rs#L331-L350). [Catalog fixture tests](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/tests/architecture_boundaries.rs#L94-L179) check many paths against a rich synthetic platform. They cannot establish authorization parity when test callers differ.

**Cause and impact.** Test topology, source support and caller authority are bundled into a simulated peer. A command, structured query and real peer can give different field behavior without the test suite isolating the reason. This observation concerns the test double only.

**Correction and proof · [WP0](#wp0).** Supply an explicit authority profile to the fixture and use it on both paths. Retain separate Local, Mesh and ambient cases. Compare the same visible and veiled projections, rejected predicates and denied writes for both encodings. Keep a separate member transport test for actual identity negotiation.

<a id="a26"></a>
### A26 · CLI clipboard acquisition runs ahead of shared validation

**Input ownership and buffering · Medium · Source-confirmed** — [C/exec:322-330](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/exec.rs#L322-L330) intercepts clipboard syntax. [C/exec:83-123](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/exec.rs#L83-L123) parses the path and flags again and reads stdin or a file to completion. [C/exec:184-231](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/exec.rs#L184-L231) gives existing files special meaning based on extension and MIME. [E/linq_parser/namespace:276-308](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/linq_parser/namespace.rs#L276-L308) independently handles ordinary set tokens. [E/context/mod:650-665](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/mod.rs#L650-L665) accepts an already materialized blob.

**Cause and impact.** Interpreting a local path belongs in CLI, but the duplicate command parser also decides eligibility, mode and how many bytes to read before the resource handler sees the request. Oversized input can occupy memory even when a later validation fails. Batch, text and one-shot behavior differ. No real clipboard content was read by the probe harness.

**Correction and proof · [WP1](#wp1), [WP8](#wp8).** Bind the action with a deferred local input description. Authorize and validate before asking the CLI to read within an explicit byte budget. Preserve literal text, file URI and MIME behavior. Use a counting reader for rejected input, exact size, overflow, broken pipe and ambiguous file-like text. No HTTP or MCP path should acquire a client-local file by interpreting its spelling.

<a id="a27"></a>
### A27 · Metric IDs do not guarantee comparable measurements

**Domain normalization · High · Source-confirmed** — [L/metrics:5-89](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/metrics.rs#L5-L89) and [B/metrics:5-89](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/metrics.rs#L5-L89) implement the same `build_metrics` function. They combine positive-capacity VRAM pools, and report `storage.peak` in MiB. [W/metrics:56-103](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/metrics.rs#L56-L103) selects the largest VRAM pool and reports the same storage ID in rounded GiB. [L/meta:4-8](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/meta.rs#L4-L8) and [B/meta:4-8](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/meta.rs#L4-L8) require CPU and memory while Windows independently omits failed acquisitions. [S/context/compute/model:163-180](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/compute/model.rs#L163-L180) explicitly marks capacity-only counters unmeasured. The metric builders filter by total capacity without consulting this flag. [S/context/meta/model:9-41](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/meta/model.rs#L9-L41) has no equivalent measured flag, and [E/context/meta:14-27](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/context/meta.rs#L14-L27) queries the adapter results directly.

**Cause and impact.** Providers own both sampling and the definition of the metric. With two synthetic GPUs using 4 of 8 and 2 of 2 capacity units, aggregate usage is 60% and the largest pool alone is 50%. An unmeasured pool can also dilute reported usage or supply a misleading zero. This example illustrates the decision rules. No multi-GPU machine was exercised.

**Correction and proof · [WP6](#wp6).** Define metric identity, population, comparable measurement kinds, missing-input behavior and units once alongside the typed projection. Native adapters supply facts. Preserve per-device evidence and omit or explicitly qualify non-comparable utilization. Exercise identical multi-device facts with differing saturation, one unmeasured pool, failed memory collection and one 1024 MiB volume across all three. Review raw-value consumers and release semantics before changing units.

<a id="parity"></a>
## 4. Behavioral parity matrices

**S** shared implementation · **E** independent equivalent behavior · **I** intentional difference · **D** divergent guarantee · **P** partial · **M** missing mechanism · **U** expressly unsupported · **?** unresolved or not exercised. Codes apply to individual guarantees. Mixed codes identify different stages. Native mechanisms are source evidence unless a probe is named. A supported-verb example appears in [A24](#a24).

### Invocation and publication

| Guarantee | Local CLI | HTTP command / Console | v2 typed resource | MCP stdio / HTTP | Fleet | Intended authority |
|---|---|---|---|---|---|---|
| Interpret input | S tokens, I file handling | S command, I MIME and preview flag | I typed version, key and AST | S dispatcher and command/resource paths | S parse plus P remote fallback | Engine command admission, transport decoding |
| Caller and permission | I Local, S resource | I connection, Host/Origin and locks, S resource | S scoped engine | I Local vs authenticated HTTP, S checks | I verified member or ambient read, scoped self | Transport identifies, engine authorizes |
| Invalid action parameters | D ignored by some handlers | D same handlers | U actions | D same handlers | D destination validation | Domain intent binder A07 |
| Preview, explicit apply and files | S Catalog, P local effects | P preview rewrite | U mutation | P command checks | D independent effects | Engine A02 |
| Discovery and query fields | S Catalog and permit | S schema, D UI ceiling | S row permit | S permitted tools and hints | I per-peer contracts | Spec and scoped engine A15/A24 |
| Batches and partial work | P late watch, M per-batch cap | P nested placeholder | U batches | D late rejection | P ordered slots, bounded peers | Engine A01/A19 |
| Completion | P exit predicate | P JSON receipt, D optimistic UI | S result or typed error | P same predicate as CLI | D failures separate | Domain reducer A03/A18 |
| Stream ownership | S engine, I writer | S engine, I SSE/binary, P URL | U continuous stream through point envelope | U synchronous stream | I destination-specific, ? remote parity for every format | Engine and media, transport drops lease |
| Learn WoL from same result | M automatic web hook | P command/subtree only | M automatic hook | M automatic hook | P depends on renderer | Explicit engine decision A20 |
| History/replay | I optional journal | I server recorder if enabled | ? no equivalent reviewed history surface | ? no equivalent reviewed tool | I peer evidence timing | Archive plus current permit |

### Native operations and providers

| Guarantee | Linux | FreeBSD | Windows | Intended authority |
|---|---|---|---|---|
| Discovery support | P TTL probe and filtered descriptors | P provider and session filters | P live task, device and manager probes | Typed facts + Catalog, A12/A24 |
| Standard metrics | E all GPUs, MiB | E same projection, GPU input may be absent | D largest GPU, GiB | Shared metric definition A27 |
| Service impact | S graph, I systemd/OpenRC/runit facts | S graph, I rc.d | S graph, I active SCM dependents and fallback | Spec planner |
| Repeated action / privilege | E no-op first | E no-op first | D elevation first | Runtime A04 |
| Verification after service action | E fresh polling, P errors folded into timeout | E fresh polling, P same | D stale fallback, I longer SCM waits | Runtime with native observations |
| Hostname | E validator, I host tools/declarative limits | E validator, I hostname + sysrc | E validator, I pending reboot | Host A16 |
| Session lock | I active graphical session and mechanism required | U [B/runtime:31-38](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/runtime.rs#L31-L38) | I workstation/session support | Runtime with native feasibility |
| Power settings restore | S transaction, I drivers [L/power/policy:99-154](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/power/policy.rs#L99-L154) | S transaction, I ACPI [B/power/policy:38-104](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/power/policy.rs#L38-L104) | S transaction, I active plan [W/power/policy:72-152](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/power/policy.rs#L72-L152) | Existing engine transaction |
| Schedule, cancel, status | S scheduler, D direct suspend and OS cancel | S scheduler, I local cancel only | S scheduler, D native abort too | Power A08 |
| Package identity and install | S name check, I selected manager | S name check, I pkg flags | S name check, I winget batches | Packages preflight, native steps |
| Scope and partial success | P APT fallback, I NixOS refusal | D OS best effort, U firmware | D USO scope and mixed completion | Packages A05 |
| Job state, interruption and recovery | S in-memory, M durable resume | S same | S same | Manager A06, re-observe on restart |
| Command deadlines and output | P byte limits, streaming lines | P bounded capture, streaming lines | P raw package buffers | Process helper A17 |
| Volume, mute, unknowns | E normalized, I 0.01 | D extra words, I OSS precision | I 0.001, D failed reads look measured | Desktop A09/A16 |
| Audio stream | I PipeWire/Pulse helpers | I OSS recording, U playback monitor | I WASAPI | Media hub, native endpoint |
| Capture and clipboard | I session-specific ladders | I grim or X11, P read-only clipboard, VT metadata | I DXGI/GDI and Win32 | Native adapter, shared admission |
| Managed startup | I units, run scripts or declarative configuration | I rc.d machine or user + cron | I user or machine task | CLI consent, native registration A21 |
| Native runtime coverage in this assessment | ? cross-build and Windows-hosted fixture tests | ? same | P workspace tests, ? consequential actions | CI and later opt-in native verification |

### Provider selection within a platform

| Implementation family | What varies legitimately | What a new implementation must inherit |
|---|---|---|
| systemd, OpenRC, runit, s6/unknown | [L/identity:15-64](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/identity.rs#L15-L64) detects native signals. Service control for s6/unknown is unsupported at [L/services:1248-1252](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/services.rs#L1248-L1252). Startup refuses unsupported init at [C/startup:526-544](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/startup.rs#L526-L544). | S stable service IDs and impact, P current per-backend completion. Unknown is distinct from stopped. |
| GNOME, KDE, COSMIC | I portal, Spectacle, COSMIC tools and settings at [L/desktop/gnome:249-290](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/gnome.rs#L249-L290), [L/desktop/kde:322-352](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/kde.rs#L322-L352), [L/desktop/cosmic:951-986](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/cosmic.rs#L951-L986) | S interface and dispatch. Keep portal consent and scale/monitor handling specific. |
| Hyprland, wlroots, X11, headless | I [L/desktop/hyprland:127-166](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/hyprland.rs#L127-L166), [L/desktop/wlroots:183-221](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/wlroots.rs#L183-L221), [L/desktop/x11:266-309](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/x11.rs#L266-L309), [L/desktop/headless:22-50](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/headless.rs#L22-L50) | U graphical operations without support. P resolver chooses by appearance and session signals, a future mixed seat may need separate selection. |
| PipeWire, Pulse, OSS, WASAPI | I [L/audio/capture:116-204](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/audio/capture.rs#L116-L204), [B/capture:45-68](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/capture.rs#L45-L68), [W/audio/capture:12-78](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/audio/capture.rs#L12-L78) | S tap and FFT, P error-driven recovery, U OSS loopback without a monitor. |
| APT, pacman, APK, XBPS, atomic images, Nix, Flatpak, firmware | I [L/packages:2541-2730](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/packages.rs#L2541-L2730) plans different manager steps and scopes. Declarative configuration and immutable deployments have distinct activation. | S scope parser, P per-track proof. Never claim an unsupported track ran. |
| FreeBSD display and clipboard | I [B/display:28-45](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/display.rs#L28-L45), [B/display:127-151](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/display.rs#L127-L151) separate grim capture from X11 monitor enumeration. [B/capabilities:180-210](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/capabilities.rs#L180-L210) restricts formats, screen and VT. | U unimplemented verbs, D provider access projection A24. |
| Peer transports | I [F/member:231-298](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/member.rs#L231-L298) varies local IPC. Verified self executes selected commands in process. Ordinary HTTP reads have separate limits. | S no verified downgrade. P error classification and coverage A11/A18. |

### State and failure parity

| Guarantee | Inventory / events | Transitions | Display | Audio | Composed media | Owner |
|---|---|---|---|---|---|---|
| Admission | S read and stream, scoped selectors | S current allowed facts | S scoped target | S target and analysis | S graph sources and controls | Engine |
| Sharing | S router for supported inventories, I private others | I generation and audience | I weak keyed capture | I weak tap and generation | I exact graph, private finite/control | Respective hub |
| Loss and re-entry | S complete baseline, I native lag reset | S generation check | I skip lag, D stale sender | I device reattach, P string classification | I init segment and keyframe, ? all codec failures | Domain worker |
| Cancellation | S lease drop, P in-flight blocking reads | S scoped stream | P signal only | P stop flags and supervisor | S stop and join, ? blocked native I/O | Last lease and native session |
| Active policy replacement | ? per-source recheck after setup | S invalidation | ? active receiver | ? active receiver | ? long-lived graph | Authority owner A15 |
| Permanent replay | U by default | U unless separately recorded | U | U | U | Optional history has separate bounded scope |

<a id="consolidation"></a>
## 5. Duplication and consolidation opportunities

| Repeated decision or mechanism | Evidence and classification | Smallest useful change |
|---|---|---|
| Three service workflows, five verbs | A04, historical. One graph planner already spans all three. | One service transition decision and receipt, three native command/observation paths. |
| Three update workers plus three snapshot-to-receipt branches | [L/packages:2892-2945](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/packages.rs#L2892-L2945), [B/packages:1129-1179](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/packages.rs#L1129-L1179), [W/packages:1264-1310](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-windows/src/packages.rs#L1264-L1310). Incidental copying around shared manager. | One enrollment result and track reducer. Keep native command generation. |
| Action checks, defaulting and effects | A01, A02, A07, A22. Missing owner. | One command visitor and typed domain binders. Preserve transport-specific refusal and revalidation. |
| Host, audio, clock conventions | A16. Duplicate lexical rules plus necessary OS interpretation. | Shared validation and units. Keep time zone database, device granularity and reboot semantics native. |
| Capability shaping and policy presentation | A12, A15, A24. Multiple authorities. | One feature/provider intersection and authoritative computed permissions. Browser retains layout and operator explanations. |
| Similar poll loops and process runners | A04, A17, A19. Semantics differ by lifetime. | Bound finite work with existing primitives. No generic retry of native changes. |
| Repeated key reconciliation | [E/watch/inventory:705-746](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/inventory.rs#L705-L746) already uses LinqR. [S/context/host/model:483-564](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/context/host/model.rs#L483-L564) compares several hand-built sets. | Preserve efficient typed watch. Evaluate LinqR only after snapshot validity and identity are fixed. A semantic host drift report still belongs to S². |
| Tile encoding, watch URL reconstruction, old release descriptions | A14, A22, A23. Incidental duplication. | Delete the encoder copy, stop promising lossy replay, check artifact lists. |
| Wrapper traits and adapter modules | [E/adapter/telemetry:4-44](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/adapter/telemetry.rs#L4-L44), [L/packages/adapter:20-75](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/packages/adapter.rs#L20-L75), [B/packages/adapter:65-100](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/packages/adapter.rs#L65-L100). Some forward, others select state and invalidate caches. | Keep narrow embeddable views. Remove pass-through receipt mapping as workflows move. Retain lifecycle, cache and privilege wiring. |

**Exact duplication check.** I compared top-level free-function text in the three adapter source trees, excluding test paths and stopping before inline test modules. I counted exact matches across operating systems with at least ten lines, including signature and final brace, after normalizing line endings. Six Linux/FreeBSD pairs matched. This intentionally misses methods, reformatted code and equivalent logic with different names.

| Same function | Linux / FreeBSD | Shared lines per copy | Judgment |
|---|---|---:|---|
| `build_metrics` | [L/metrics:5-89](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/metrics.rs#L5-L89), [B/metrics:5-89](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/metrics.rs#L5-L89) | 85 | Domain projection, consolidate first (A27). |
| `volume_id_from_mount` | [L/storage:163-184](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/storage.rs#L163-L184), [B/storage:105-126](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/storage.rs#L105-L126) | 22 | Share the stable slug rule only. Keep mount grouping and pool evidence native. Test collisions and ordering at [L/storage:403-412](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/storage.rs#L403-L412) and [B/storage:334-348](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/storage.rs#L334-L348). |
| `normalize_iso8601_offset` | [L/clock:46-62](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/clock.rs#L46-L62), [B/clock:45-61](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/clock.rs#L45-L61) | 17 | Equivalent lexical normalization. |
| `parse_localtime_symlink` | [L/clock:66-79](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/clock.rs#L66-L79), [B/clock:64-77](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/clock.rs#L64-L77) | 14 | Equivalent Unix convention. Keep separate OS path lookup. |
| `slug_id` | [L/devices:254-266](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/devices.rs#L254-L266), [B/devices:282-294](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/devices.rs#L282-L294) | 13 | Share only if the same identity constraints and collision rules are intended. |
| `days_from_civil` | [L/session:46-55](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/session.rs#L46-L55), [B/session:28-37](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-freebsd/src/session.rs#L28-L37) | 10 | Low priority. Reuse on the next timestamp change. |

These six pairs account for **161 repeated lines** beyond the first copies. The metric inconsistency matters more than the number of lines saved. No new utility crate is justified by the short functions alone.

<a id="history"></a>
### History and change scenarios

Counts below use `git diff --name-only REV^ REV`. They include documentation, renames and tests. They show how far changes spread. Effort cannot be inferred from file counts. The local history had 94 reachable commits. Large release commits combine unrelated changes, so co-change alone cannot establish causation.

| Change | Evidence | Interpretation |
|---|---|---|
| [COSMIC](https://github.com/sylin-org/s2/commit/0b3a6f2) | 6 files, 3 in Linux adapter. | Existing desktop seam keeps a major extension local. |
| [Service impact](https://github.com/sylin-org/s2/commit/ac1009f) | 11 files, all three adapters, spec, engine and CLI. | The shared graph is a successful extraction. Repeated convergence remains. |
| [Hostname](https://github.com/sylin-org/s2/commit/54babf5) | 10 files, all three native crates plus engine and spec. | Common validation shipped with independent orchestration. Later UI fixes `7c02a0b` and `29b9da8` touched how users see errors. |
| [Web unification](https://github.com/sylin-org/s2/commit/5cbcd52) and [wire fix](https://github.com/sylin-org/s2/commit/4d056e9) | 6 files across web/fleet/engine, then 4 files across spec/engine/web for duplicate JSON keys and card encoding. | A single flow reduces route duplication. Independent representations still need cross-boundary tests. |
| [MCP unification](https://github.com/sylin-org/s2/commit/a453a6f), [context split](https://github.com/sylin-org/s2/commit/df90754), [media graph](https://github.com/sylin-org/s2/commit/f93e49c) | 43, 335 and 69 files respectively. 29 of the graph change's files were in media. | Shared dispatch and graph ownership are already established. Another crate-wide reorganization would repeat substantial churn. |
| [0.5.0](https://github.com/sylin-org/s2/commit/8a5adb7) and [HEAD](https://github.com/sylin-org/s2/commit/09e8f46) | 260 files then one CLI test fix for multicall coreutils. Earlier `53bf6e7` supplied a missing WoL fixture, `e490350` adjusted headless Windows tests. | Repeated fixture corrections justify separating deterministic contracts from host assumptions. The evidence does not show that every platform difference is a regression. |

**A. Add a compositor.** For a provider like COSMIC, expect two existing Linux modules (`probe.rs`, `desktop/mod.rs`), one new implementation and fixtures. The interface at [L/desktop/mod:50-107](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/mod.rs#L50-L107) has ten methods covering identity, appearance, monitors, capture and controls. Detection at [L/probe:153-181](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/probe.rs#L153-L181) uses appearance as a selector. A capture-only provider would reproduce unrelated appearance behavior or edit a ladder. Prefer extending one native ladder when only capture varies. Reuse [L/desktop/gnome:275-290](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-adapter-linux/src/desktop/gnome.rs#L275-L290) as a boundary example, generic display and policy tests, and existing unsupported behavior. Only a new public capability should require Catalog and engine changes.

**B. Change the universal meaning of update completion.** Three native step reducers, three enrollment receipt branches, the engine predicate and at least two UI decisions must be reviewed today. Existing planner tests can pass while mixed failures remain green. After WP2 and WP4, change one track reducer and a table of outcome expectations. Native classification remains specific.

**C. Fix disappearance during verification.** A fix to Linux's polling loop leaves FreeBSD's loop and Windows fallback untouched. A shared verifier requiring a fresh observation fixes the decision for all three. Native API failures must still be mapped correctly. For ordinary reads the corresponding test is an unavailable snapshot followed by a valid empty one.

**D. Remove an implementation.** Case-insensitive tracked search for COSMIC under `crates/` finds only three Linux files. `InitSystem::Runit` occurs in **11 files**, including CLI startup, identity, hostname, services, session, power, substrate and tests. Removal needs explicit decisions for existing units, provider fallback, advertised labels and setup guidance. A typed supervisor fact removes the generic label switch, but the OS still owns its integration points. Do not create a plugin loader to avoid deleting three static registrations.

<a id="target"></a>
## 6. Proposed target architecture

Keep the existing composition root, traits and feature gates initially. Move decisions inside the owning context before changing public Rust contracts. Put pure declarations and externally meaningful data in spec, use engine-private types for execution, and keep OS handles behind the provider. The diagrams map proposed responsibilities within the existing crates.

```text
 caller and transport ─► authenticate, decode, declare delivery capabilities
                                  │
                         S2Engine scoped request
                                  │
                  bind intent, effects, sources and limits
                   │              │                  │
             point or watch   domain operation    fleet request
                   │              │                  │
             LinqR permit     inspect, plan       resolve target
             and selection    preview or apply    forward intent
                   │              │                  │
            source lease      native port       destination repeats
            or MediaGraph     fresh evidence    authorization and plan
                   └──────────────┴──────────────────┘
                         typed result and evidence
                                  │
                 CLI exit, HTTP body, MCP result, UI
```

```
 spec ◄── engine contexts ◄── OS adapters, fleet, HTTP, CLI
   ▲            │
   └── media ◄──┘     native sessions implement media contracts
```

The runtime call from an engine context into a native port is the inverse of the compile-time dependency. Native code implements the port. The context never imports an OS implementation. Windows IPC wiring can remain an explicit target-specific exception in web and fleet.

### The invoker and its limits

1. **Decode once.** Translate shell, v2 and tool input to the existing typed command vocabulary. Preserve structured arguments and case-sensitive keys. A transport declares whether it can stream, perform local file I/O or accept mutations. Authentication supplies the ring. A command cannot grant itself a capability.
2. **Bind before acquiring.** Resolve the Catalog node and operation, normalize parameters, validate the complete batch, enumerate effects and required source/verb pairs, apply explicit commit rules, and reject impossible delivery. Keep preview as an observation with its own source checks. Compile every query through the same caller-scoped permit used for discovery. Do not enumerate restricted resources to determine how many are inaccessible.
3. **Inspect only approved facts.** Obtain actual support, available targets and privilege evidence. A new compositor implements native operations behind the existing Linux boundary. A new update manager returns supported tracks and native steps. Neither chooses policy posture or what counts as complete.
4. **Plan once per request.** A plan contains resource and stable target identities, requested scope, prerequisites, expected effects, evidence freshness, limits and verification method. Preview projects the plan. Never execute a preview string, trust a serialized grant or promise a reservation across requests. At commit, resolve again and revalidate identity, policy, scope, privilege and readiness. If material assumptions changed, report that a new preview is needed.
5. **Execute under the right owner.** The provider owns native handles and translates native status. The engine owns the deadline and outcome. Apply no automatic retry to non-idempotent work after ambiguous dispatch. Reject conflicting work or serialize it by resource where the OS requires it. Peer commands repeat admission on the target.
6. **Report proof.** Keep request rejection, delivery failure, admission, execution and observation distinct. Publish completed steps even if later steps fail. Stream framing and terminal rendering remain at the edges.

### Representative interfaces

Illustrative Rust-like pseudocode shows the desired division. Names here are proposals. No new public types or routes are required for the first fixes.

```rust
fn invoke(engine: &S2Engine, caller: Caller, input: S2Command, sink: Delivery)
    -> Result<S2Response, S2Error>
{
    let scoped = engine.for_caller(caller.ring, caller.read_only);
    let intent = bind_tree(input, sink)?;
    let admitted = scoped.authorize_sources(intent)?;
    scoped.execute_admitted(admitted)
}

// Private to runtime. Only native mechanisms differ.
trait ServiceControl {
    fn inspect(&self, key: &ServiceKey) -> Result<ServiceFacts, NativeFailure>;
    fn dependencies(&self, key: &ServiceKey) -> ImpactEvidence;
    fn dispatch(&self, step: &NativeStep, until: Deadline) -> DispatchResult;
    fn observe(&self, key: &ServiceKey, until: Deadline) -> Observation<ServiceState>;
}

fn service(port: &dyn ServiceControl, request: AdmittedService)
    -> Result<ServiceOutcome, S2Error>
{
    let before = port.inspect(&request.key)?;
    let plan = resolve_service(request, before, port)?;
    if plan.preview() { return Ok(planned(plan)) }
    if plan.proven_noop() { return Ok(satisfied(plan)) }
    revalidate(&plan, port)?;
    let sent = port.dispatch(plan.step(), plan.deadline());
    verify_service(plan, sent, |key, until| port.observe(key, until))
}
```

The code omits error conversion and concrete lifetime types. `ServiceFacts` may include a provider-selected safe command representation. SCM handles stay native. A restart may require stop, native wait, then start. The engine owns the invariant that an accepted restart is never a no-op and its final status requires fresh evidence. Native dispatch must obey the remaining deadline, including intermediate waits.

| Before | After | What becomes inherited |
|---|---|---|
| `RuntimeAdapter::service_verb` returns `MutationReceipt` | Native service operations supply facts, dependencies, dispatch and post-state | Preview, no-op order, impact, error semantics, verification and receipt |
| `PackagesAdapter::system_update_run` owns a complete job | Manager-specific plan lists native tracks and scope evidence. Engine submits and reduces steps | Conflict prevention, progress bounds, partial failure, restart evidence and job identity |
| `DesktopAdapter::namespace_set` receives host and desktop tokens | Host owns validated rename. Desktop binds endpoint and typed value. Native implementation applies a target-specific operation | One vocabulary, arity and selection, platform-specific precision and activation |
| `check_command_policy` in MCP plus visitors in web and fleet | Engine-private analyzed command, used for preflight and revalidated at execution | Effect completeness, including nested commands and transport limitations |
| `assemble_this_rollup` used as source | Narrow observations feed reusable reducers and optional rollup | Bounded acquisition, explicit gaps and comparable drift |
| Raw descriptor reconstructed into generic shape | Declared verbs intersect provider support, then caller policy | Discovery cannot invent operations. Missing evidence remains unknown. |

### Capability and error contracts

* Extend the existing resource declaration only where two consumers need the same fact. Keep identity, shape, schema, keys, applicable verbs, operation selector, default exposure, watch source and true source dependencies together. Check referenced paths and dependency cycles. Dynamic inputs such as media graphs still enumerate runtime targets.
* Keep **declared**, **implemented**, **available now**, **caller permitted**, and **observed recently** separate. Unknown hardware is not absent hardware. Unsupported means no implementation. Unavailable describes a missing current prerequisite. Denied is the permission decision. Degraded means a named limitation with usable evidence. Do not reveal restricted reasons to an unauthorized audience.
* Keep a native failure code, kind and safe explanation. Preserve `S2Error` for rejected requests and `FleetFailureKind` for failed transport or remote calls. Represent an accepted effect with a typed domain outcome, such as planned, already satisfied, queued, dispatched, verified, partial, failed or unverified. Reboot required is a separate fact. Preserve typed service fields. Parse no status from prose.
* A receipt should include the operation, stable resource, mode, backend, evidence before and after, proof level, pending work, relevant timestamps and safe follow-up. Project existing wire shapes where truthful. Unknown future outcomes remain indeterminate. A consumer must not infer success merely from transport success. Avoid adding a second permanent receipt API.

### State transitions and ownership

```text
service    inspect → preview | blocked | already satisfied | dispatch → verify
                                                               ├─ fresh match
                                                               ├─ observed mismatch by deadline
                                                               └─ evidence unavailable
update     idle → reserved(id) → running(id, track) → terminal(id, track results)
power      pending(id) → cancelled | replaced | claimed → sent | dispatch failed
stream     starting → live → stopped | failed → retired
snapshot   valid baseline → comparable delta | gap → fresh baseline
```

| Object | Owner and enforceable lifetime |
|---|---|
| Caller, grant, policy generation | One invocation or subscription. Constructors private to engine. Recheck at consequential dispatch, before sharing and on generation change. Scope caches by effective visibility. |
| Native resources | Provider owns handles, driver buffers, child processes, sockets, temporary capture files and native cleanup. Finite command owner drains, kills and reaps. A detached operation explicitly transfers ownership and reports acceptance. |
| Watch and media | Hub owns admission and generation. Subscribers own leases, projection, event count and timeout. Terminal worker closes senders on every exit. Retire only the matching generation. Release the registry lock before blocking joins. |
| Job and pending schedule | Manager owns generation, progress, cancellation point and result. Workers write through generation-checked handles. A subscriber disconnect must not silently cancel committed native work. No implied replay following process death. |
| Policy and files | State directory resolution stays shared. Serialized policy writes stage privately, sync, replace and publish, with an explicit durable/volatile result. A failed edit retains last good state. Separate optional cache persistence from operator-owned snapshot exports. |
| Host settings and startup | Provider owns native changes. Power checkpoint owns the exact prior plan and conflict check. Startup owns only identified registrations and protected copies. Do not remove external changes or replay an interrupted update automatically. |
| Connections and registrations | Web owns listeners and caller context. Fleet owns route, pin, I/O limits and typed response. Server lifetime owns advertisements, readiness, withdrawal and bounded maintenance. |

<a id="decisions"></a>
## 7. Architectural decisions and alternatives

| Decision and evidence | Alternative considered | Why this choice, cost and residual trade-off |
|---|---|---|
| Keep ten contexts and blanket `SystemAdapter`. Narrow only expensive consumers (A04, A10, A16). | Replace all traits with per-resource objects or retain complete provider workflows. | Existing dispatch and build selection work. Narrow ports allow failure injection without a new registry. Public trait migration still needs coordination. |
| Bind intents and effects centrally (A01, A02, A07, A14). | More transport checks or making all commands dynamically registered. | A private exhaustive match can fail compilation when a variant is added. Requires one normalization pass and maintained domain rules. Native checks remain indispensable. |
| Derive permissions and support as distinct projections (A12, A15, A24). | Send raw policy and duplicate the evaluator in JavaScript, or make provider labels normative. | Server already owns all required inputs. Returning calculated values needs a reviewed representation and invalidation. Curated UI categories can remain. |
| Give each consequential domain a small state machine (A03–A08). | Use a universal transaction trait, force rollback everywhere, or retain provider receipts. | Power policy has a real inverse. Reboots and package updates often have none. A shared disposition plus domain-specific evidence removes duplicated success decisions without promising reversibility. |
| Prefer explicit unknowns and fail early when old shapes cannot encode them (A09–A11). | Continue numeric defaults with a warning or immediately make every scalar optional. | Critical comparisons become honest without a flag day. Consumers may now receive more explicit errors. Future schema changes must be coordinated. |
| Share bounded process execution and terminal cleanup selectively (A13, A17, A19). | One asynchronous runtime abstraction for all work, or another always-on supervisor. | A focused standard-library helper fits finite commands. Evaluate an existing dependency-neutral workspace home first. Media sessions and interactive shells retain specific lifetime semantics. |
| Preserve typed failure across the wire (A03, A18). | Change all HTTP statuses or infer from text at the last renderer. | Receipt detail survives transport and localization. CLI exit semantics and mixed fleet policy still require explicit decisions. |
| Keep local plans and static composition (A20–A23). | Persist every job, introduce plugins or centralize all platform data in the CLI. | There is no demonstrated requirement for replay or runtime loading. Explicit ownership and conformance checks cost less. Separate release channels still need their own packaging and integrity checks. |

<a id="tests"></a>
## 8. Testing and enforcement strategy

### Evidence from this assessment

The mandatory commands ran offline in a disposable copy of tracked files at the pinned revision with a copy of the existing FreeBSD sysroot. This kept the existing release artifacts untouched. The fixture harness was a separate temporary Rust program linked to the built libraries. It did not replace repository tests or call real service, power, package or configuration mutations.

| Check | Result |
|---|---|
| `cargo test --workspace -- --test-threads=1` on Windows | 732 passed, 0 failed, 1 ignored. The ignored Windows Koi identity test requires a local SYSTEM service. |
| `cargo clippy --workspace --all-targets --no-deps -- -D warnings` | Passed |
| `scripts/build-release.ps1 -Check` | Passed host and cross-target checks and all four release builds for Windows x86_64, Linux musl x86_64 and i686, and FreeBSD x86_64. No artifacts were deployed. |
| `cargo test --locked -p s2-engine --features history history -- --test-threads=1` | 9 matching tests passed, including seven SQLite history tests. |
| `python -B packaging/test_publish.py` and `node --test packaging/npm/test/launcher.test.js` | 10 and 4 passed respectively, offline. |

No native FreeBSD/Linux behavioral run, deployment, real update, reboot, live policy edit, network soak or registry publication was performed. Cross-compilation establishes build compatibility only.

### Reproducible isolated probes

Use `S2Engine::isolated` with `FixtureAdapter`, and for injected faults implement the ten platform traits with the required methods delegated to `FixtureAdapter`. Leave optional methods at defaults unless overridden below. Under default features implement `MediaAdapter::media_host` with a synthetic name. Never forward these scenarios to a real adapter. Controls P1 and P2 use no real service or peer. The harness counted 167 `Catalog::nodes()`. The results below describe the current behavior, before any proposed correction.

| ID | Setup and operation | Observed result |
|---|---|---|
| P1 | Override `session_lock` to record `dry` and call the fake implementation. Call `mcp::handle_mcp_jsonrpc` as Local, both safety flags false, `tools/call` → `s2_exec` with `run session.lock then watch service.inventory take 1`. | One fake call with dry false, then `isError=true` and watch guidance only. |
| P2 | Adapt `SelfProvider` at [E/tests:1402-1455](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/tests.rs#L1402-L1455). Use a verified self card, `for_caller(Local, true)`, and the same restore command as that test. Panic if any remote transport opens. | No replies, one failure, `action_failed()` false. |
| P3 | Start foreground A. Finish OK and retain its handle through an in-memory channel. Start foreground B and finish OK. Call `finish_err` on A's saved handle. | The same B job ID went from completed to failed. |
| P4 | Preview `run session.lock extra --dry-run` on the spy, and `update.check`, `power.cancel` and `substrate.restart` with the same extra argument on FixtureAdapter. Separately call `parse_update_run_args` with security then all scopes. | All four previews accepted. Duplicate scope returned All with reboot false. |
| P5 | Capture baseline with FixtureAdapter. Return `Err(S2Error::Adapter(...))` only from `processes` in the second adapter. Run `assemble_this_rollup`, `capture_host_snapshot` and `HostDiff::between`. | Available coverage, zero processes, one baseline process, one removal. |
| P6 | Count calls to memory, storage, devices, sockets, services and processes in P5. Reset before each `execute_str`. | `get cpu.usage` and `get storage` both succeeded and each made six counted calls. In a second run a separate `namespace_capabilities` counter also recorded one call per command. |
| P7 | Call `MachineCard::from_mdns_txt` with synthetic identity and only valid OS and architecture fields. | Available coverage, OK health, GPU “none”. Pruning implication follows from code, no peer was contacted. |
| P8 | `DisplayCaptureHub::new`, default capture methods returning unavailable, default options, no key, JPEG preference false, 32 ms interval. Receive A's error, retain A, resubscribe B and inspect B after 100 ms. | Subscriber count two, `try_recv` empty rather than closed or new error. Source confirms the worker breaks and entry retains a sender. The delay alone would not prove indefinite waiting. |
| P9 | In Node evaluate only [U/app:10303-10340](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/ui/app.js#L10303-L10340). Supply Mesh default read, Local override on recording inventory, no clamp and the audio root. Compare the same read with Rust's default `effective_ceiling`. | JS Mesh, Rust Local. Other default overrides do not affect that example. No browser or policy file changed. |
| P10 | Return an otherwise available `resource_descriptor` for `system.clipboard.content` with `access = Ro` from the synthetic `MetaAdapter`. Call `describe_namespace` as Local. | `Rw Available`. Repeated with only a read-only `system.clipboard` parent and the same child lookup, with the same result. This isolates the merge independently of OS availability. |

### What already protects the design

* [Architecture tests](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/tests/architecture_boundaries.rs#L29-L182) check ownership, shape, explicit defaults and fixture dispatch. [Dependency and feature checks](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/tests/architecture_boundaries.rs#L304-L480) constrain unsafe code, dependencies, manifests and media dormancy. [Commit tests](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/tests/architecture_boundaries.rs#L482-L559) catch forged explicit-apply combinations. The literal-switch scan at line 561 covers selected files and source patterns. It cannot prove behavior.
* [H/tests:4049-4233](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/tests.rs#L4049-L4233) already compares local, HTTP, MCP, watch and fleet paths. [H/tests:1089-1176](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/tests.rs#L1089-L1176) covers permitted discovery and rejection of hidden predicates. [H/tests:3054-3105](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/tests.rs#L3054-L3105) and [H/tests:3356-3472](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-web/src/tests.rs#L3356-L3472) exercise stream policy. [C/mcp:114-145](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/mcp.rs#L114-L145) checks dispatcher symmetry. [F/member:435-459](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-fleet/src/member.rs#L435-L459) tests the member acknowledgement. These are starting points for a shared harness.
* [E/watch/tests:43-131](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/watch/tests.rs#L43-L131) covers fan-out, last drop and silent masked changes. [M/display/tests:175-211](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/display/tests.rs#L175-L211) and [M/pipeline/tests:337-378](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-media/src/pipeline/tests.rs#L337-L378) exercise healthy sharing. Add terminal failure with an outstanding lease. [S/impact:410-450](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-spec/src/impact.rs#L410-L450) exercises cycles and denied enumeration. [E/power_policy:301-332](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/power_policy.rs#L301-L332) tests conflicts and rollback evidence. [E/history:507-668](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-engine/src/history.rs#L507-L668) covers limits, shared eviction, rollback, schema drift and veiling. Keep [rule proofs](../../crates/s2-engine/tests/verify_rules.rs) in test builds.
* CLI setup tests at [C/setup:943-1184](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/setup.rs#L943-L1184) and startup tests at [C/startup:797-886](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/startup.rs#L797-L886) cover consent and managed units. [C/startup/unix:178-221](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/crates/s2-cli/src/startup/unix.rs#L178-L221) exercises replacement and protected destinations. Native activation and rollback require separate evidence.

### Enforce inherited behavior

| Layer | Proposed automatic check | Test owner and fixtures |
|---|---|---|
| Compile time | Private constructors for admitted intent, bound target and job handle. Exhaustive mapping for command effects, source requirements and dispositions. No arbitrary strings as proof of success. | Engine modules, compile every feature combination already in CI. Keep Cargo dependency checks. |
| Catalog | For every node and supported verb run declared, missing-provider, read-only-provider and denied-caller cases. Check operation binding, keys, source presence, dependency cycles, inherited verbs and schema budgets. | Spec and engine integration tests, generated cases from declarations, separate expected privacy fixtures to avoid self-confirming tests. |
| Admission | Pair the same intent through CLI tokens, v2 where applicable, both MCPs, HTTP GET/POST and verified self. Reject invalid or restricted inputs before acquisition. | Counting fake OS, isolated HTTP router and offline fleet provider. Record invoked sources, effects, response and exit status. |
| State machines | Enumerate legal steps and inject failure at each transition. Include cancellation before and after claim, foreign handle, retry, lost evidence, restart and repeated apply. | Deterministic clock, scripted port responses, barriers and call logs. Use table-driven permutations before adding any dependency. |
| Streams | Compare complete, duplicate, over-budget, lagged and recovered snapshots. Apply limits after reconciliation, never collapse distinct arrivals. Exercise repeated attach/drop and policy changes with fast and stalled consumers. | LinqR keyed replay and native invalidation fakes. Assert final open count zero, queue bounds, no recompile per frame and no use of excluded payloads. |
| Provider-specific | Translate actual sanitized OS output into stable facts. Verify enum mapping, device identity, quantization, manager flags, privilege, missing tools and unknown states. | Adapter-local parser tests, fake executors and native read-only smoke. Use disposable, specifically authorized systems for consequential integration tests. |
| Operator surfaces | Compare outcomes, policy values and lifecycle UI transitions against fixed engine results. Check CLI exit, MCP `isError`, HTTP body and client tone. | Existing JS runtime and offline fixtures, no new UI framework. Preserve accessibility and zero `innerHTML`. |
| Recovery and release | Exercise failed write, crash boundary, stale files, rollback, independent installer channels, matching artifacts and native startup ownership. | Temporary directories, failure injection, existing Python and Node tests and CI. Keep lab execution separate from cross-builds. |

An effective conformance suite takes a provider factory, a declared capability set and a scripted environment. For a supported operation it asserts no effect in preview, one dispatch on commit, a fresh observation before verified success, stable failure category and cleanup at every exit. For an unsupported operation it requires an explicit reason and zero dispatches. Test expected capabilities independently so a broken provider cannot opt out by claiming nothing. Platform CI or authorized native runs must still verify real SCM access, session consent, USO completion evidence, OSS device behavior, driver teardown, rc.d ownership and compositor wakeups.

For future changes use the repository gates plus [CI feature and target checks](https://github.com/sylin-org/s2/blob/09e8f46c7515c44333363aa52dd028e3af44c5a0/.github/workflows/ci.yml#L31-L51). CI currently invokes workspace tests without the local single-thread option. Preserve the documented serialized Windows gate for hardware-sensitive runs. Compare source-call counts, high-water marks, idle worker counts and tail latencies on the same synthetic input before and after. No timing threshold is claimed from this assessment.

<a id="roadmap"></a>
## 9. Prioritized migration roadmap

**Start with independent corrections, then consolidate.** WP0 is a reusable test foundation. Each urgent fix can land with its own focused reproduction without waiting for the broader suite. Complexity is relative to this workspace. Small changes stay within an existing owner, medium changes touch several consumers, large changes coordinate all three providers or a public contract. Each row below is independently reviewable. Split by operation when needed.

<a id="progress"></a>
### Implementation progress

The findings, probes and line references above describe the pinned baseline. This log records changes in the working tree against that baseline. The immediate fixes and WP0 through WP9 have local implementation and verification evidence. See [combined verification](#combined-verification) for the implementation gates and [native deployment](#lab-verification) for the subsequent rollout and live findings. The baseline test totals in [section 8](#tests) belong to the original assessment.

| Package | Implementation | Regression evidence |
|---|---|---|
| 0a | Check synchronous delivery before invoking any clause. HTTP accepts a standalone streaming GET. Both MCP transports use the same dispatcher. | P1, nested watch after lock, supported preview followed by live fake, HTTP MCP preview batches |
| 0b | Require a completed SCM wait and independent fresh observation. Missing status or startup mode becomes unknown. | Synthetic restart, timeout, stopped target, missing readback and missing start mode |
| 0c | Require process evidence and a complete audit before saving or comparing a snapshot. Read CPU from host facts and storage from volumes. Treat missing discovery evidence as uncertain. | P5 through P7, clean empty inventories, failed process and service sources, recovery and exact call traces |
| 0d | Give each update generation its own immutable-on-completion snapshot. Publish identity with admission. Retire display senders on both capture failures and let worker exit close the channel. | P3 and P8, retained handles, repeated late joins with old receivers still held, busy enrollment |
| 0e | Preserve failed fleet destinations, conflicts and incomplete jobs. Check native track results before reboot. Share enrollment receipts. Respect direct and inherited read-only providers. | P2 and P10, OS track failure, timeout, conflict, unknown outcome, skipped and mixed destinations |
| WP0 | Extend the coverage fixture with an acquisition and effect log. Use Mesh read-only for both peer fixture calls. Run Console checks in CI. | P1 through P10 across [engine contracts](../../crates/s2-engine/src/adapter/tests.rs), [job contracts](../../crates/s2-engine/src/operator.rs), [fleet](../../crates/s2-engine/src/tests.rs), [cards](../../crates/s2-spec/src/fleet_query.rs), [HTTP](../../crates/s2-web/src/tests.rs), [Console](../../crates/s2-web/tests/console.test.js) and provider tests |

**Completed 0a through 0e and WP0, 28 December 2026**

| Check | Result |
|---|---|
| Baseline failure controls | Seven engine regressions failed before the changes and the minimal TXT card reproduced false pruning. The other cases use synthetic inputs or native seams. |
| `cargo test --workspace -- --test-threads=1` | 748 passed, 0 failed, 1 ignored. The Koi pipe identity check requires a local SYSTEM service. Two earlier runs missed the Windows cached CPU and event wake timing checks during concurrent compilation. Both passed unchanged on the full rerun. |
| `cargo test --locked -p s2-engine --no-default-features -- --test-threads=1` | 145 passed. The [boundary suite](../../crates/s2-engine/tests/architecture_boundaries.rs) also checks parameterless actions against the catalog. Its existing path dispatch guard caught an early CPU and storage shortcut. The implementation now uses the provider contract. |
| `cargo test --locked -p s2-engine --features history history -- --test-threads=1` | 9 passed. |
| `cargo clippy --workspace --all-targets --no-deps -- -D warnings` | Passed. |
| `node --test packaging/npm/test/launcher.test.js crates/s2-web/tests/console.test.js` and `python -B packaging/test_publish.py` | 3 Console, 4 launcher and 10 publication checks passed. |
| Windows release entry points | CPU and storage queries returned namespace reads. Four malformed previews and conflicting scopes returned exit 1. Read-only stdio MCP accepted a point batch and rejected a preview followed by a watch. [HTTP MCP](../../crates/s2-web/src/tests.rs) covers equivalent admission. |
| `scripts/build-release.ps1 -Check` | Passed host and cross-target Clippy and all four release builds. Independently recomputed and matched all four SHA-256 digests for Windows x64, Linux x64 and i686 musl, and FreeBSD x64. |

**Scope of proof.** The [Windows service](../../crates/s2-adapter-windows/src/services.rs) and [update](../../crates/s2-adapter-windows/src/packages.rs) tests use deterministic readback and command results. [FreeBSD](../../crates/s2-adapter-freebsd/src/packages.rs) simulates the OS track and [Linux](../../crates/s2-adapter-linux/src/packages.rs) exercises plans with and without the narrow helper. The [CLI test](../../crates/s2-cli/src/tests.rs) checks both nonzero exit and the retained failure count. No live service mutation, system update, reboot or deployment was used to verify these behaviors. Cross-compilation does not certify native execution.

**Contract choices.** An incomplete snapshot is rejected. An explicit empty inventory is valid. A failed fleet destination propagates failure even alongside successful replies. The response retains individual results. A snapshot with a destination requires a writable local caller. In-memory snapshots remain reads. See [update behavior](../HOWTO.md) for the supported scope restrictions. WP4 below supersedes the initial APT helper check. A request to Windows Update is evidence of dispatch only. No automatic restart follows an unverified installation. The Console reads server-computed permissions, including composite reads. The [policy endpoint](../../crates/s2-web/src/routes/meta.rs) adds `effective_ceilings` without changing the policy file. Duplicate scope and reboot arguments are rejected, as are extra arguments on actions with no parameters.

**Independent WP9 release checks (A23).** Updated the [packaging guide](../../packaging/README.md), [handover](../../CONTINUATION.md), workspace map, vision and quickstart. The new [offline inventory check](../../packaging/test_publish.py) compares release uploads and actual Node platform selection against the publication manifest and requires each guide to name every binary. It failed on the old guide and passed after correction. All 11 publication tests and 7 Node tests passed. Existing versioned npm pins stay unchanged until publication. No tag, upload or registry change. The independent encoder change (A22) compared the old tile helper with the media encoder on 4,097 prefix lengths and all 65,536 two-byte values. All matched. Removed the duplicate from [fleet tiles](../../crates/s2-web/src/routes/fleet.rs). See WP9 below for operation selection, scheduling and cache semantics.

**WP1 implementation and test checkpoint.** [Engine admission](../../crates/s2-engine/src/admission.rs) checks the ordered effects of the whole tree before execution. HTTP, MCP, CLI, peer routing and scoped engine calls share the decision. Scope and delivery rules are in the [operator guide](../HOWTO.md#batches-previews-and-local-input). Unknown fleet syntax requires verified mutation routing. Transport-specific GET, safety lock and member restrictions remain. The CLI binds a file or stdin only after parsing the set action, then checks policy before probing or reading. Only a standalone nonsensitive watch with the original text and matching parsed intent gets a link.

The local limits are 128 leaves, eight concurrent workers per batch and 16 MiB per clipboard input. LinqR query operators cannot perform scoped synchronous native effects with individual receipts and thread joins. The [batch executor](../../crates/s2-engine/src/lib.rs) uses bounded groups and joins every worker in order. A runtime error adds a typed `clause_failure` result with its original index. Sequential work stops and earlier receipts survive. This adds a response variant for Rust embedders. The command grammar has no watch barrier.

Three tests failed on the WP0 baseline for a later validation error after a lock, an oversized batch and an ambiguous watch. All passed after the change. The full workspace rerun passed 754 tests with one ignored. It caught and corrected the precedence of caller denial over the local lock. An authorization failure for a read-only self destination now occurs before discovery. Fleet tests classify removed grammar as untrusted. Minimal features passed 148 tests. See the combined verification record below.

**WP2 implementation and test checkpoint.** The [outcome classifier](../../crates/s2-engine/src/outcome.rs) derives CLI and MCP status and adds a computed `disposition` to receipt envelopes. The [Console](../../crates/s2-web/ui/app.js) uses that evidence. A peer cannot override the computation with a label. Fleet reads fail automation on partial failure while preserving each reply. A capability skip is a known exclusion, and an entirely empty response is unconfirmed. The [verified transport](../../crates/s2-fleet/src/relay.rs) and [ambient client](../../crates/s2-fleet/src/fanout.rs) preserve typed errors. An audio retry requires a missing endpoint or [explicit interruption](../../crates/s2-media/src/dsp.rs). Provider messages no longer determine fleet failure class or reattachment. Rust embedders matching every error need to handle `Peer` and `AudioInterrupted`.

The WP2 workspace run passed 757 tests with one ignored. Strict Clippy and four Console tests passed. Probes vary wording, forge a presentation label, round-trip receipt details and distinguish failed, mixed, skipped and empty results. See [action responses](../HOWTO.md#interpreting-action-responses).

**WP6 implementation.** All three native adapters use [standard metrics](../../crates/s2-engine/src/adapter/metrics.rs). Storage uses MiB. CPU, DRAM, commit, GPU and peak storage have one projection. The GPU metric requires every pool to have measured usage and uses checked totals. LinqR's disk monitor demonstrates sums and keyed views. A plain sum cannot distinguish incomplete telemetry or require both counters to be valid for the same GPU population. A fixed checked fold applies those source rules. An unavailable storage source no longer impersonates an empty inventory.

[Snapshots](../../crates/s2-engine/src/adapter/inventory.rs) carry source observations and memory pool identity. The [comparison](../../crates/s2-spec/src/context/host/model.rs) rejects incomparable inputs. `HostDiff::between` now returns a result. Reused process IDs with changed names produce a removal and an arrival. Capture refuses duplicate identities and unmeasured pools. Legacy files require [a fresh baseline](../HOWTO.md#metrics-and-comparable-snapshots). An empty or ambiguous GPU label cannot prove absence. Strict Clippy and the workspace suite passed with 758 tests and one ignored before the WP3 cutover.

**WP3 service lifecycle.** The [engine](../../crates/s2-engine/src/adapter/service.rs) owns preview, no-op before privilege, identity recheck, dispatch and positive readback. A restart always dispatches if allowed. Native implementations supply the operation and dispatch it. Windows retains SCM handles and waits. Linux and FreeBSD use fresh keyed observations. Impact can remain unknown without blocking an otherwise authorized action. The old complete adapter workflow is gone.

The five-verb table covers all three readback models, denied dependency evidence, privilege, command failure, disappearance and timeout. Strict Clippy and the workspace suite passed with 759 tests and one ignored. Live service mutation parity requires separate opt-in verification.

**WP4 update resolution.** The [resolved plan](../../crates/s2-engine/src/update.rs) drives preview and execution. Adapters supply native steps and accepted exits. Only the engine can publish terminal outcomes. A failed step stops execution. A dispatch-only track prevents completion and reboot even when later tracks succeed. APT helper presence cannot prove security-only origins, so this replaces the earlier conditional plan with a specific refusal. FreeBSD checks required tools before preview. Windows resolves USO and optional winget separately. Jobs and their bounded tails are process-local.

The WP4 run passed strict workspace Clippy and all 760 executable tests with one ignored. Rebuilding while the power schema was changing invalidated the subsequent rustdoc run. The combined verification below supersedes this intermediate build.

**WP5 power and finite commands.** [Power scheduling](../../crates/s2-engine/src/operator.rs) records dispatching, dispatched or failed and prevents older completions from replacing newer claims. Immediate suspend replaces the pending timer. Local cancellation only removes an unclaimed timer in the same process. Explicit OS cancellation never changes that timer. See [the operator guide](../HOWTO.md) for scope and result semantics.

The [finite command runner](../../crates/s2-engine/src/finite.rs) drains both outputs without per-pipe threads and checks cancellation and a common deadline even after the direct child exits. Linux and FreeBSD use nonblocking Unix socket readers. Windows keeps the only native read probe in the [private FFI module](../../crates/s2-adapter-windows/src/packages.rs) using an exclusively owned [PipeReader](https://doc.rust-lang.org/std/io/struct.PipeReader.html) and [PeekNamedPipe](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-peeknamedpipe). The runner terminates its direct child. It cannot guarantee termination of descendants. A command with inherited writers can time out after the parent has exited. Captures fail on overflow. Update progress retains up to 25 lines at 2 KiB per line. Dedicated media and interactive input paths retain independent ownership.

An isolated Linux musl harness passed four cases using the actual runner on a local, network-disabled container. These covered separate arguments and environment, code 2, concurrent 512 KiB streams and overflow, a sleeping child and an inherited descriptor held for four seconds against a 200 ms deadline. No changes were made to live power, service or update settings. Display sender retirement was checked in 0d. A temporary synthetic source also proved teardown during an in-flight capture, lag beyond the 32-slot queue and a 30-second pacing delay. The last receiver left and the worker released its provider reference in each case. In-flight native calls must still return before the worker can unwind.

**WP4 and WP5 verification.** The combined workspace suite passed 763 tests with one ignored, including rustdoc. Strict Clippy, 157 minimal engine tests, 9 history tests, 8 Node tests and 11 publication tests passed. The Windows setup and lifecycle helpers also use the finite runner in the final pass.

**WP7 policy and discovery.** [Capability rows](../../crates/s2-engine/src/adapter/inventory.rs) separate provider verbs and caller permissions. The Console uses Rust-computed ceilings. The [policy writer](../../crates/s2-web/src/routes/meta.rs) checks the revision and persists before publishing. A stale concurrent edit must retry. Failed saves leave the active policy unchanged. Replacements invalidate [subscriptions](../../crates/s2-engine/src/watch/mod.rs) including quiet streams and media receivers. Queued items are discarded at the guarded boundary. Bytes already sent cannot be recalled.

Strict Clippy, 765 workspace tests with one ignored, 158 minimal engine tests and 9 history tests passed at this checkpoint. Coverage includes failed saves, conflicting edits, hot reload and quiet and buffered subscriptions. An additional synthetic matrix ran 577,152 verb checks per build with and without default features. It crossed catalog entries, implementation, caller permission, hardware and session states, all four postures, three caller rings, the lock and all verbs. Backend renaming left status and permissions unchanged. Native hardware and session combinations have only representative coverage.

**WP8 host, audio and startup.** [Host](../../crates/s2-engine/src/context/host.rs) owns naming. [Shared input rules](../../crates/s2-engine/src/intent.rs) reject non-finite ratios and an unobserved toggle. The engine checks direction, key and native identity again before live dispatch. Provider-specific precision and naming restrictions remain native. A Linux test that assumed a missing mute state meant false failed. Separate tests now exercise explicit mute, observed toggle and unknown state.

[Registration](../../crates/s2-engine/src/registration.rs) centralizes scope, names and ownership tests. Startup now identifies the scope of the launched process. Existing managed deployments need to refresh the registration and start the new instance to use the restart command. Scheduling a restart gives no assurance that the successor is healthy. A simulated interruption at activation step two stopped the sequence and retained the managed definition. A foreign replacement during removal was preserved. Tests also swap or remove an audio endpoint between binding and dispatch. Cross-OS live activation and successor checks remain outstanding.

**WP9 scheduler, catalog and Wake-on-LAN.** The [indexed scheduler](../../crates/s2-engine/src/schedule.rs) bounds synchronous work per invocation and preserves slots through panic and cancellation. Callers with no cancellation source run to completion. LinqR query operators do not own synchronous mutation dispatch and per-target failure receipts. [Operation declarations](../../crates/s2-spec/src/catalog/contracts.rs) now distinguish path selection from a control subcommand. The catalog test checks matched and mismatched selectors across declared operations. A separate parser and admission probe passed positive and negative examples for all 11 declarations. A fleet test used a bare 50 as a ratio. The corrected test accepts 50% as a preview and treats the malformed value as untrusted.

The requested decision is automatic learning from complete verified peer observations. [Fleet execution](../../crates/s2-engine/src/fleet_exec.rs) owns learning for CLI, HTTP and MCP, including read-only observations. Rendering has no cache effect. Only a unique verified, available peer with a complete power or Wake-on-LAN inventory and one usable enabled NIC qualifies. Filtered, projected, truncated or ambiguous observations cannot replace a remembered address. Both inventory and cache read policy must allow the caller. A policy change during collection invalidates the opportunity to learn. The [cache](../../crates/s2-engine/src/operator.rs) retains the last qualifying address across restarts until replacement or manual deletion. This preserves offline wake. A cache hit never authenticates a peer. A failed private file replacement leaves memory unchanged.

<a id="combined-verification"></a>

**Combined verification, 28 December 2026.** Earlier counts above describe individual checkpoints. The default peer fixture lacks power telemetry and produced a capability failure without learning. With complete synthetic Mesh replies, disabling either inventory or cache read access blocked learning for both inventory and whole-power reads. Restoring permission learned only from a unique verified peer with available coverage. Partial coverage and a colliding alias still blocked learning.

| Check | Final working tree result |
|---|---|
| Workspace and strict Clippy | 774 passed, zero failed, one ignored on each of two runs including the exact single-threaded workspace gate. The ignored identity probe requires a local SYSTEM Koi service. Strict all-target workspace Clippy and formatting passed. |
| Engine features | 163 passed without defaults and 9 history tests passed. |
| Release packaging | 8 Node launcher and Console tests, 11 Python publication tests passed. |
| Windows release | CPU, storage, MiB metrics and four dry runs passed. Invalid volume, hostname, duplicate scopes and nonterminal watch exited 1. Read-only stdio MCP accepted two previews and rejected two streaming batches. The user install and both removal scripts parsed as PowerShell. Machine installation preview rejected a binary outside Program Files as intended. |
| HTTP and peer execution | Loopback command, HTTP MCP, streaming, typed query, cache and verified transport tests passed, including expired trust and refusal to downgrade. |
| Linux x64 and i686 releases | Five CLI cases passed on each architecture in a network-disabled container with a read-only root. They covered CPU, hostname preview and rejection, timer cancellation preview and a rejected watch batch. A second x64 probe simulated systemd files in isolated temporary mounts. User and machine previews selected the matching restart command when both units existed. Foreground and unmanaged user cases refused restart. |
| Cross-target release | `scripts/build-release.ps1 -Check` passed for Windows x64, Linux x64 musl, FreeBSD x64 and Linux i686 musl. All four SHA-256 digests and executable architectures matched. Both Linux binaries lack a dynamic interpreter. FreeBSD was cross-compiled only. |

The pre-deployment probes used temporary programs against the workspace artifacts. They did not register services or install packages. Outstanding evidence includes physical device teardown, real supervisor replacement, native service mutation and actual update tracks. The source-level work and local results above do not imply those operations were run.

<a id="lab-verification"></a>
### Native deployment and verification

**28 December 2026.** Rolled out the locally built 0.5.0 binaries to 15 Linux x64 machines, one Linux i686 machine, one FreeBSD x64 machine and one Windows x64 workstation. Verified the running Linux executables through the supervisor PIDs, the FreeBSD process path and executable, and the Windows task and installed file against the release hashes. Kept rollback copies or prior versioned releases, existing bind addresses, posture, privilege and startup scope. Removed the per-host transfer stages. NixOS and Guix activated native declarations referencing the prebuilt files. The NixOS login shell had no S² command on its search path. Its managed service uses the versioned executable directly.

| Area | Native result |
|---|---|
| Admission, receipts and HTTP MCP | The remote hosts returned point batches and preview receipts. Duplicate cancellation scopes and nonterminal watches failed before execution. All 17 remote policy responses exposed 167 catalog entries. The i686 and Guix instances retained their read-only clamps and omitted write permission for hostname. |
| Service lifecycle | Against a temporary systemd service, enable, start, restart, stop and disable converged in native readback. Repeating start preserved the PID and returned `already_satisfied`. Restart changed it. Previews left state unchanged. Removed the test service. Windows service control was previewed only. |
| Power and updates | Local timer cancellation previews worked. All 17 remote hosts rejected an unavailable security-only plan. Fifteen previewed software updates. Guix had no supported imperative package manager and NixOS required declarative updates. Windows previewed software and refused security-only. No update, power transition, or wake packet was dispatched. |
| Observation and audio | All 17 remote executables returned CPU and storage observations, MiB metrics and read-only stdio MCP previews. Sixteen saved and compared fresh snapshots. Guix reported partial service coverage and rejected snapshot capture. Windows and FreeBSD produced volume and toggle previews. Seven Linux service contexts reported unavailable audio. All nine refused invalid levels and hostnames. No audio settings were changed. |
| Policy lifecycle | An isolated loopback server with temporary private state closed an open service watch with an error and completion after stream denial. Reconnect returned 403. Malformed reload and a forced save failure preserved the denial. Restoring storage and permission allowed reconnect. The saved file mode was 0600. |
| Startup | Confirmed new process identities after live S² restarts under systemd, NixOS systemd, OpenRC, runit and FreeBSD rc.d. Guix activated via Shepherd. Its S² restart and service inventory were unavailable at this stage. |
| Fleet and Wake-on-LAN | From Windows the CPU query and global memory ranking each returned 18 successful replies and zero failures. The global limit returned eight rows. A projected NIC query added zero cache entries. The complete inventory learned exactly four eligible peers and a cached-name wake preview succeeded. |

**Windows follow-up.** The initial live restart check exposed an intermittent three-second timeout while loading the ScheduledTasks cmdlet. The [Windows adapter](../../crates/s2-adapter-windows/src/substrate.rs) now checks the exact name, running state and managed description through Task Scheduler automation. The restart helper uses a delay independent of stdin, pins the current process and waits for the previous launcher to finish. Four candidate previews took 0.32 to 0.40 seconds. The installed instance returned a scheduled receipt and handed off to a new process with the same limited interactive principal, policy posture and lock settings. Three subsequent previews took 0.44 to 0.47 seconds. The four remembered addresses survived the restart and the repeated CPU query again returned 18 replies.

**Post-fix gates.** The workspace passed 775 tests with one ignored. The ignored Koi pipe test passed separately. All 163 minimal engine tests, nine history tests, strict workspace Clippy, formatting, cross-target Clippy and all four release builds passed. Only the Windows artifact changed. Rechecked the installed hashes and live 0.5.0 process identities on all 18 systems against the final release.

**Initial inbound Windows limitation (resolved below).** Three remote observers each reached all 17 Unix targets. Two additional identities referred to the same workstation. The ambient request was denied at LAN privilege and the verified request ended before acknowledgement. The limited interactive task could dial out but could not open Koi's registration pipe. A direct check returned access denied. The existing limited task, Koi permissions and exposure policy were preserved. The Koi pipe identity test passed when explicitly run. The identity test checks outbound pipe ownership and does not grant registration rights.

### Follow-up deployment on Windows and Guix (28 December 2026)

**Windows inbound registration resolved.** With operator approval, changed the existing interactive task from limited to highest privileges under the same account. The task still uses the same launcher, triggers, bind address and policy. This elevates the entire S² process and allows Koi registration. Koi pipe permissions and LAN policy are unchanged. See [Windows registration](../adapters/windows.md#14-koi-member-calls-on-windows).

Elevation restored inbound calls but left a duplicate ambient entry for the OS hostname. The [publisher](../../crates/s2-cli/src/serve_cli.rs) now uses the verified local member label when available. It preserves the original card when Koi is disabled or membership cannot be established. Publication does not grant trust.

Three independent Unix observers and the workstation each received 18 CPU replies with zero failures. After a live S² restart, the new process was still elevated. All 17 remote hosts reached the workstation by its Koi member name. Every remote fleet query included the workstation exactly once with no failures. Fifteen observers returned 18 results. The two loopback-only observers (Guix and i686 Linux) each returned all 17 peers and omitted only themselves. Direct local CPU reads succeeded on both. The Windows policy response matched its pre-replacement value.

**Guix service inventory resolved.** Activated the locally built Linux x64 executable through the existing Guix System declaration. The installed profile, live executable and local artifact matched. The [Shepherd adapter](../../crates/s2-adapter-linux/src/services/shepherd.rs) reads the system socket and resolves provisions before filtering. Both the staged CLI and deployed API matched native state and main PID for all 60 non-transient services. The live sample contained 61 rows including one transient session, 22 reported PIDs and 139 required edges. The S² point query matched the running PID and two requirements.

Doctor completed five domains with zero degraded. HTTP snapshot, a saved CLI snapshot and diff, and an initial service watch event succeeded. From Windows, both the CPU and service inventory fleet queries returned 18 replies and zero failures. The Guix service row matched Shepherd across Koi.

**Boundaries at the inventory rollout.** The Guix daemon retained its locked read-only policy. A caller without system socket access still receives an explicit capability error. At that point service restart preview returned an unsupported backend and substrate restart was unavailable. Use the native Guix System lifecycle. See [Guix inventory semantics](../adapters/linux.md#guix-system-and-gnu-shepherd).

**Verification and rollout scope.** The workspace passed 778 tests, with the one ignored Koi pipe identity test passing separately. The minimal engine suite passed 163 tests and the history suite passed nine. Formatting, strict workspace and cross-target Clippy, all four release builds and SHA-256 checks passed. This follow-up replaced only the Windows and Guix binaries at version 0.5.0. The other 16 hosts retained their previous 0.5.0 builds and participated in verification. Rollback copies were retained on both updated machines.

### Guix service control and managed restart (28 December 2026)

**Service operations.** The [Shepherd provider](../../crates/s2-adapter-linux/src/services/shepherd.rs) uses the system socket for start, stop, restart, enable and disable. The [shared service executor](../../crates/s2-engine/src/adapter/service.rs) distinguishes runtime eligibility from autostart. It checks fresh observations and leaves unsupported or unverified transitions explicit. Shepherd can lose the process-derived executable path on stop and gain it on start. For a process-backed restart the adapter requires a new main PID.

**Managed restart.** The [Guix declaration](../../packaging/guix/s2.scm) sets machine scope. The [restart provider](../../crates/s2-adapter-linux/src/substrate.rs) checks the enabled, running `s2` provision, its PID, executable and machine scope. The serving process must be the registered daemon. A privileged one-shot CLI from the same executable can manage it locally. The delayed helper checks the PID again before invoking Shepherd. A scheduled receipt still needs independent readiness verification.

**Deployment and verification.** Replaced only the Guix x64 release and its machine-scope declaration, retaining rollback copies. The active profile and running process matched the locally built 0.5.0 artifact. The policy response was identical before and after deployment.

| Check | Observed outcome |
|---|---|
| Service lifecycle | Tested all five previews and live actions on a disposable Shepherd service, first with the staged release and again with the installed executable. Independent `herd status` reads confirmed each transition. Restart changed the main PID. Repeated disable, enable, start and stop returned `already_satisfied`. Removed the fixture and confirmed zero matching rows. |
| Restart | The staged executable could not claim the existing daemon. After activation, CLI and HTTP previews agreed. The installed privileged CLI returned `scheduled`. A new main PID, a successful API read and matching native and fleet PID observations confirmed the handoff. The new daemon continued to report restart support. |
| Access boundaries | HTTP refused both live actions under the existing read-only clamp. An ordinary account could not inspect the system socket or preview a managed restart. A preview against the Shepherd root service returned `unsupported_backend`. Runtime enablement does not change the Guix boot declaration. See [operator instructions](../HOWTO.md#managing-shepherd-services). |
| Regression checks | Doctor completed five domains without degradation, snapshot succeeded and all 60 stable service states and PIDs matched Shepherd. An initial fleet read returned 17 results during another member's reboot. The repeat returned 18 service inventory replies and zero failures, including the new Guix PID. |
| Local gates | 781 workspace tests passed and the ignored Koi pipe test passed separately. The minimal engine suite passed 164 tests and history passed nine. Formatting, strict workspace and cross-target Clippy, four release builds and four SHA-256 checks passed. |

### Fleet-wide release and regression results (28 December 2026)

**All 18 running installations match the latest local build.** All already reported 0.5.0, so the rollout used SHA-256 to identify the required replacements. The Guix release already matched. Replaced 16 remote executables and the Windows executable, then checked every native supervisor, running PID, installed artifact and API identity. The Linux checks hashed the running executable. On FreeBSD and Windows the process path identified the installed file to hash. The following prefixes identify the artifacts in the verified release manifest.

| Target | Hosts | Replaced | SHA-256 prefix |
|---|---:|---:|---|
| Linux x86_64 musl | 15 | 14 | `0ff2b3ab77c45dc2` |
| Linux i686 musl | 1 | 1 | `0bd201d8c4e89e5f` |
| FreeBSD x86_64 | 1 | 1 | `14254011b6066e31` |
| Windows x86_64 | 1 | 1 | `2c5c379b38bec84b` |

**Settings preserved.** All 18 effective policy responses matched the pre-deployment fingerprints. Every instance reported 167 policy entries. Checked native registrations before and after, normalizing only the versioned executable paths on Bluefin and NixOS. The Windows task export matched exactly, including the elevated interactive principal. The Guix and i686 read-only clamps remained locked and rejected live commands. Removed the staging files and disposable services. Retained rollback copies.

| Regression area | Result |
|---|---|
| Local release gates | 781 workspace tests passed with one ignored. The live Windows Koi pipe test passed separately. All 164 minimal engine tests, nine history tests and eight Node console and launcher tests passed. The workspace included the rule verification suite. Formatting, diff checks, strict Clippy, cross-target checks, four local release builds and all manifest hashes passed. |
| Admission and transport | All 18 endpoints returned two-part point batches and power cancellation previews over HTTP and preview receipts through HTTP MCP. Duplicate preview flags, duplicate cancellation scopes, nonterminal watches, invalid volume and invalid hostname inputs were rejected. Read-only stdio MCP returned a preview from every installed binary. |
| Observation and streams | All 18 passed service and storage inventory, MiB metrics, doctor with available coverage, HTTP snapshot, CLI file snapshot and diff, and a bounded CLI service watch. Tested Guix and NixOS CLI paths with administrative access. |
| Service control | Disposable systemd and Shepherd services converged on enable, start, restart, stop and disable. Repeated start kept the PID, and restart changed it. Shepherd also returned already-satisfied receipts for repeated enable, disable and stop. Windows service control was previewed only. |
| Managed restart | Live requests produced new healthy processes on systemd, NixOS, OpenRC, runit, FreeBSD rc.d, Shepherd and Windows Task Scheduler. The Guix HTTP clamp denied live restart and allowed the preview. The matching privileged CLI performed the restart. Confirmed readiness by fresh reads. |
| Policy and teardown | In a temporary loopback server with isolated state, stream denial ended an active watch with error and completion. Reconnect returned 403. Malformed reload and a forced persistence failure retained the denial. Restoring the policy allowed a new watch. No deployed access policy was edited. |
| Fleet discovery and ranking | All 17 remote observers saw Windows once. Fifteen returned 18 results. Guix and i686 each returned 17 peer results on their loopback-only configurations. All 17 reached Windows by verified name after restart. Final CPU and service queries from Windows returned 18 results each with zero failures. Global memory ordering returned eight rows from 18 responses. Build suitability covered all 18 candidates with zero degraded sources. |
| Wake-on-LAN | The projected query left the cache unchanged. Complete inventory refreshed the four eligible entries. A cached-name wake preview passed and all four entries survived restart. No packet was sent. |

#### Gaps at the fleet rollout before the follow-up below

- **Update coverage.** Software-update preview succeeded on 16 installations. Guix has no supported imperative update manager and NixOS requires its declarative rebuild. All 18 declined security-only execution plans at preview time. No software update, reboot or power transition was dispatched.
- **Audio context.** Windows and FreeBSD previewed volume and mute toggle. None of the 16 Linux service contexts could preview volume. Five Linux login contexts could preview mute toggle. The remaining 11 tested Linux CLI contexts could not, including the two administrative sessions. These results describe session access. Hardware presence was not inferred. No audio setting was changed.
- **NixOS CLI access.** The managed executable is in a root-only release tree and the ordinary login has no `s2` on PATH. The explicit installed path passed under administrative access. A user-facing package would need a separate declaration. Directory permissions were preserved.
- **Shepherd ownership.** The running Guix daemon rejects a direct service restart of itself. A different service produced a normal preview. Use the [managed restart path](../HOWTO.md#managing-shepherd-services) for the daemon. Runtime enablement still does not persist boot configuration.
- **Name resolution.** One verified SSH alias failed to resolve once during the final check. Retrying the same pinned alias succeeded, including the Windows member read and release and policy checks. No persistent connectivity failure remained.

### Linux session audio, security update planning and NixOS CLI (28 December 2026)

**Rollout.** All 18 hosts now run the follow-up 0.5.0 release. Verified executable hashes against the local manifest and compared effective policy responses and native registrations before and after the rollout. The NixOS package addition and changed release paths were the only intended registration changes. The Windows task definition remained identical. Guix and i686 retained their locked read-only clamps. Removed all staging copies and retained rollback files.

| Target | Running installations | SHA-256 prefix |
|---|---:|---|
| Linux x86_64 musl | 15 | `16a1b05e51ab6062` |
| Linux i686 musl | 1 | `9ee8f8fcfab958e7` |
| Windows x86_64 | 1 | `3e6f3495ad24ea45` |
| FreeBSD x86_64 | 1 | `34149f84362feb9d` |

**Machine audio.** The [Linux session selector](../../crates/s2-adapter-linux/src/audio/session.rs) binds helpers to the active local desktop, validates socket ownership and drops privileges. The original daemon policy still controls access. Five Linux daemons gained playback inventory and volume and mute controls. Both readings matched native user-session observations on all five. Previewing volume and mute left both values unchanged. During an event watch, the helper ran as the active user with zero supplementary groups and exited after the subscription ended. No audio was recorded.

The other 11 Linux service contexts still reported unavailable playback. One had a PipeWire socket but no native playback endpoints. Other observed limits included absent clients, missing sockets and a greeter session. The selector excludes remote, ambiguous and non-user sessions. See [desktop prerequisites](../adapters/linux.md#machine-audio-and-active-desktop-sessions).

**Security-only planning.** Ten installations returned exact-scope previews. The [APT selector](../../crates/s2-adapter-linux/src/packages/apt_security.py) requires trusted security metadata and checks the full proposed transaction. Nine APT hosts passed, including i686. One selected a single eligible upgrade and eight selected zero from local indexes. The [Windows Update Agent selector](../../crates/s2-adapter-windows/src/packages/security.ps1) returned a single security-filtered track with zero cached candidates. Normal Windows software and all-scope plans still selected their expected tracks. An empty local selection is not proof that a host has all available patches.

Eight hosts still returned explicit unavailability (Alpine, two Arch-family systems, Bluefin, FreeBSD, Guix, NixOS and Void). A general upgrade would violate the requested scope. These managers need independent evidence of a security-only transaction before support can be enabled. No repository refresh, download, package installation or reboot was requested by these security tests. Live security installation and reboot behavior remain unverified. See [update scope semantics](../HOWTO.md#interpreting-update-results).

**NixOS CLI resolved.** The [machine module](../../crates/s2-cli/src/startup.rs) publishes a separate executable through `environment.systemPackages`. The active system profile and daemon executables matched the local release. An ordinary SSH login found `s2` on PATH and passed CPU, service inventory, doctor and read-only stdio MCP checks. The private service state directory remained inaccessible to that account.

**Regression evidence.** 782 workspace tests passed, with the ignored live Koi pipe test passing separately. The minimal engine suite passed 164 tests and history passed nine. Four [offline APT regressions](../../crates/s2-adapter-linux/tests/apt_security_test.py) covered holds, origin trust, unexpected dependencies and version drift. [Simulated Windows results](../../crates/s2-adapter-windows/tests/security_selector.ps1) covered a nonempty cached selection, incomplete search, wrong classification and missing license consent under both Windows PowerShell and PowerShell 7. Formatting, strict Clippy, cross-target checks, all four local builds, 11 release automation tests and eight Node tests passed. HTTP and MCP regression probes on all 18 hosts matched expected capabilities. Final fleet CPU and service inventory queries each returned 18 replies and zero failures.

### Security review and Linux audio follow-up (28 December 2026)

**Scope.** Ten hosts have exact-scope security previews, nine through APT and one through Windows Update Agent. The other eight can now produce a [read-only review](../../crates/s2-engine/src/update.rs) via `s2 run update.apply scope=security --dry-run`. The review has `plan_kind=advisory_review`, `executable=false`, a null candidate count, no install commands and no reboot. It cannot enter the job manager. Missing evidence, requests for live installation and automatic reboot on those providers remain unsupported. See [the operator guide](../HOWTO.md#interpreting-update-results).

| Provider | Local review evidence | Remaining decision |
|---|---|---|
| Alpine | 1,113 packages, zero cached upgrades | Check branch-specific fixes and dependency closure. |
| Arch family (two) | 1,275 and 1,001 installed packages, zero pending changes in either cache | Match derivative advisories and review a coordinated upgrade. |
| Void | 664 installed packages and 23 unclassified transaction changes | Determine which revisions address advisories and review library transitions. |
| Bluefin | Booted image, no cached update | Verify the target image against publisher advisories. An image-level advisory no longer marks every changed RPM as security-related. |
| NixOS | 636 active closure paths | Compare patched inputs and review a new system generation. |
| Guix | 70 system profile entries | Check grafts and compare system generations. |
| FreeBSD | Seven packages with local VuXML findings, no newer versions in the cached catalog | Check repository freshness and assess the base system separately. |

The [Linux provider](../../crates/s2-adapter-linux/src/packages/security.rs) queries local metadata. The [FreeBSD provider](../../crates/s2-adapter-freebsd/src/packages/security.rs) checks affected package versions against the cached catalog. It delegates ordering and repeat audits to pkg. A separate check compared Alpine package origins with the [main](https://secdb.alpinelinux.org/v3.24/main.json) and [community](https://secdb.alpinelinux.org/v3.24/community.json) SecDB files. Native APK version comparisons covered 169 matching origins and 1,013 listed fixes. No compared version fell below a listed fix. The daemon does not fetch those files. No inventory was sent to an advisory service. These checks neither installed security updates nor requested a reboot.

**Audio.** Playback inventory increased from five to eight of 16 Linux daemons. Alpine gained the matching PulseAudio client utilities. A Debian Wayland desktop gained the distribution PipeWire and WirePlumber user services with their dependencies, with no package upgrades or removals. Its existing PulseAudio configuration hashes matched. The [Guix service](../../packaging/guix/s2.scm) can find PulseAudio clients from the Guix store. A user session still has to supply the socket. The greeter socket belongs to another account and was excluded.

The remaining eight hosts had ALSA playback nodes but no active local graphical session or session audio server. Installing physical devices would not satisfy the [desktop session requirements](../adapters/linux.md#machine-audio-and-active-desktop-sessions). They remain headless. Diagnostics now distinguish an ineligible session, missing user socket, missing client and unreachable endpoints. Native volume and mute matched all eight reachable sessions before and after control previews. No sound was recorded.

**Fleet preview routing.** An initial security preview from each of two operating systems returned 17 peer replies and one self-route error. Koi excludes tunnels to self. The [fleet executor](../../crates/s2-engine/src/fleet_exec.rs) now evaluates explicit dry runs for the verified initiating member through the caller-scoped engine. Live routing and policy gates are unchanged. A regression test covers a local preview and denial of the same read-only caller's live request.

The 32-bit host subsequently took 13 to 15 seconds for a direct APT preview. That exceeded the default six-second member read timeout. The [verified transport](../../crates/s2-fleet/src/fanout.rs) now allows 50 seconds for a validated security preview, including the provider's 45-second selector budget. Live changes, ambient calls and other actions keep their existing deadlines. An explicit timeout override takes precedence.

**Deployment.** All 18 installations run 0.5.0. Verified running binary hashes against the local manifest and compared effective policy and native registrations. The only intended differences in registration were release paths and the Guix client PATH. The Windows task XML stayed identical. Guix and 32-bit Debian retained locked read-only policies. Native rollback copies remain available.

| Target | Hosts | SHA-256 prefix |
|---|---:|---|
| Linux x86_64 musl | 15 | `fcafe6f39214eef6` |
| Linux i686 musl | 1 | `5f66f581dd9456cb` |
| Windows x86_64 | 1 | `238c181794355a58` |
| FreeBSD x86_64 | 1 | `83fe9ac017d85dba` |

**Verification.** Security previews from Windows and Linux each returned 18 replies, ten exact previews and eight reviews, with no failures or skips. Requests for automatic reboot on all eight review-only providers were rejected. The fleet tests exercised dry runs only. Live security installation and reboot remain unverified.

**Residual limits.** Direct HTTP and MCP regression checks passed across all hosts, including a retry of the i686 security preview. A separate package installation on i686 temporarily prevented APT from proving a complete selection. Once configuration finished, the direct preview and a repeated 18-member security preview succeeded. The final fleet power-cancel preview also returned 18 replies. Shorter telemetry calls remain sensitive to latency. A CPU read on Void and service inventory on i686 timed out during fan-out, then passed individually through both local HTTP and verified fleet routes. The extended security timeout does not apply to those reads. Temporary deployment files were removed.

The workspace passed 786 tests and a separate live Windows Koi pipe check. All 164 reduced-feature engine tests, nine history tests, 11 release automation tests, four APT selector tests, both Windows PowerShell and PowerShell 7 selector runs and eight Node tests passed. Formatting, strict workspace and cross-target Clippy, release builds and manifest checks passed.

### Fleet telemetry deadlines and FreeBSD package remediation (28 December 2026)

**Observed failure and fix.** In the third baseline round the 32-bit Linux member timed out on both CPU and service inventory. Verified reads had the same two-second connection and six-second response limits as ordinary operations. The [fleet provider](../../crates/s2-fleet/src/fanout.rs) now allows eight seconds for each verified connection stage and 20 seconds for the HTTP exchange on member reads, including card discovery, typed queries and read-only previews. Verified security previews retain a 50-second response limit. Live mutations and ambient requests keep the shorter defaults. Explicit client timeouts override the defaults. [Connection errors](../../crates/s2-fleet/src/member.rs) and [HTTP timeouts](../../crates/s2-fleet/src/http_client.rs) now identify the failed stage and its budget. There is no request replay or trust downgrade. Slow or unreachable peers can still exhaust those budgets.

**Telemetry verification.** After the Windows initiator update, three rounds of CPU and service inventory returned all 108 expected replies against the previous receivers. During rollout the 32-bit machine temporarily disappeared from discovery and returned with a new uptime. Excluded those 17-member runs from the success count. Rechecked its native service, executable and policy. On the completed rollout, three rounds from Windows and three from Linux each queried all 18 hosts for both resources. All 216 replies arrived with no skips or failures. A Windows security preview also returned all 18 replies, ten exact plans and eight advisory reviews.

**FreeBSD investigation.** Refreshing VuXML and the configured signed quarterly catalog confirmed seven affected packages. Quarterly had no newer candidates. A separately verified [Latest catalog](https://docs.freebsd.org/en/books/handbook/ports/) supplied five fixed builds. The general upgrade simulation with the production repository name also selected nine unrelated dependencies. Rejected that plan. A targeted install preserved the automatic flags, required no removals, passed integrity checks and selected just the five replacements. This was an operator-managed exception. The S² security review remains non-executable.

| Advisory | Before | After | Result |
|---|---|---|---|
| [Zstandard](https://vuxml.freebsd.org/freebsd/e4b216ea-ecf4-11f1-9f1e-00a0980083d7.html) | `zstd 1.5.7_3` | `1.6.0_1` | Cleared |
| [GStreamer](https://vuxml.freebsd.org/freebsd/aa923e16-b6a9-431e-af5c-aaa15a927c4b.html) | Core and bad plugins `1.28.9`, base plugins `1.28.9_1` | Core `1.28.10_1`, both plugin packages `1.28.10` | Three cleared |
| [X font library](https://vuxml.freebsd.org/freebsd/c26f4a22-e2f6-11f1-97f8-589cfc10a683.html) | `libXfont2 2.0.9` | `2.0.10` | Cleared |
| Python [POP](https://vuxml.freebsd.org/freebsd/6d3488ae-2e0f-11f1-88c7-00a098b42aeb.html) and [IMAP](https://vuxml.freebsd.org/freebsd/0be929a5-2e0f-11f1-88c7-00a098b42aeb.html) | `python312 3.12.16_1` | Unchanged | CVE-2025-15367 and CVE-2025-15366 |
| [Setuptools](https://vuxml.freebsd.org/freebsd/690144e9-4f88-11f1-982e-00a098b42aeb.html) | `py312-setuptools 63.1.0_4` | Unchanged | CVE-2025-47273 |

The package manager automatically updated itself during installation despite its omission from the preview. Restored `pkg 2.9.2` from the signed base repository and verified its checksum and repository attribution. All 946 package names, automatic flags and repository labels matched the baseline. Only the five intended versions differed. The quarterly catalog and package-manager configuration hashes matched. Retained rollback archives and removed temporary catalogs. The five builds are ahead of quarterly until that branch catches up.

**Post-install checks.** All installed dependencies passed validation. The five updated packages passed checksum checks. The Zstandard round trip succeeded. GStreamer loaded core, base and bad plugins at 1.28.10 with no blacklisted files. Both a fresh native audit and S² reported **two remaining affected packages**. Neither signed branch offered a newer candidate for either package. Python has 58 reverse dependencies and setuptools is required by gobject-introspection. The following sections record the subsequent backports and current verification status. Avoid passing untrusted input to POP or IMAP commands and avoid fetching untrusted package archives with the affected setuptools version. No system Python replacement, pip override or advisory suppression was applied.

**Release verification.** All 18 services ran 0.5.0 with the manifest hashes below at this stage. The later backport reporting deployment supersedes the FreeBSD hash. Native registrations, policy fingerprints, the elevated Windows task definition and the two locked read-only clamps were checked. Direct HTTP and MCP probes passed on all 18 installations. The workspace passed 787 tests plus the separate live Koi pipe check, 164 reduced-feature tests, nine history tests, 11 release automation tests, four APT selector tests, the Windows selectors under two shells and eight Node tests. Formatting, strict Clippy, cross-target checks and release checksums passed.

| Target | Hosts | SHA-256 prefix |
|---|---:|---|
| Windows x86_64 | 1 | `84667a12d48241eb` |
| Linux x86_64 musl | 15 | `bf47d0e1c90afbfe` |
| Linux i686 musl | 1 | `f9d783ae4a9b7692` |
| FreeBSD x86_64 | 1 | `54e642c58d0156ed` |

### FreeBSD Python and setuptools backports (28 December 2026)

**Result.** Applied and verified local backports for the three advisories above. The installed versions remain `python312 3.12.16_1` and `py312-setuptools 63.1.0_4`. A fresh VuXML audit and S² security preview still report **two affected package versions**. The database covers [all Python 3.12 builds for POP](https://vuxml.freebsd.org/freebsd/6d3488ae-2e0f-11f1-88c7-00a098b42aeb.html), [all Python 3.12 builds for IMAP](https://vuxml.freebsd.org/freebsd/0be929a5-2e0f-11f1-88c7-00a098b42aeb.html) and [setuptools versions below 78.1.1](https://vuxml.freebsd.org/freebsd/690144e9-4f88-11f1-982e-00a098b42aeb.html). No advisories were hidden and no package versions were inflated. Track these as locally mitigated pending vendor packages.

| Advisory | Backport and verification |
|---|---|
| CVE-2025-15366 | Applied the [CPython 3.13 IMAP rule](https://github.com/python/cpython/blob/3.13/Lib/imaplib.py) to the 3.12 command path. Tested rejection of NUL, CR and LF in text and byte arguments before sending, cleanup of deferred literals, and acceptance of a valid quoted argument. |
| CVE-2025-15367 | Applied [CPython's POP command validation](https://github.com/python/cpython/pull/143924). Tested rejection of ASCII controls and DEL, and acceptance of an ordinary command. Applications passing control characters in credentials may now receive `ValueError`. |
| CVE-2025-47273 | Adapted the [setuptools fix](https://github.com/pypa/setuptools/pull/4951) to the installed package index API. Constrained decoded names to a single file, rejected dot entries and NUL, and refused symbolic link destinations. Tested ordinary names, encoded separators, invalid names, symbolic links and legacy egg naming without a network download. |

**Build and deployment.** No compatible fixed binary was available in the signed catalogs checked. Retaining the 3.12 ABI and the FreeBSD package layout protected 58 Python reverse dependencies and the gobject-introspection dependency on setuptools. Built both packages and the verifier on the Windows workstation using the original package archives. The only changed payloads were three Python modules, their eight packaged bytecode files and the setuptools RECORD. Every unrelated payload was compared byte for byte. A second local build reproduced both SHA-256 digests. No build or package creation ran on the FreeBSD machine.

| Local package | SHA-256 |
|---|---|
| `python312-3.12.16_1.pkg` | `86317740e71b478f814d0235c9a1762b82fe1597b77b1f575629da401667b195` |
| `py312-setuptools-63.1.0_4.pkg` | `1f396b250ca43a6f7b74a785e9628cbd622edccebd65c3f05f40c984d510d3f1` |

Rehearsed replacement against an isolated copy of the package database. The live deployment used the verified local archives with rollback guards. All 946 package names, versions, repository labels and automatic flags matched the baseline, along with package locks, repository configuration, file lists and dependency links. The packages carry `built_by=local-security-backport-20261228`, `base_sha256` and `security_backports` annotations identifying their local origin. Verified both package checksum sets, all installed dependencies, TLS imports, GLib introspection and S² HTTP and MCP probes. The S² executable, service registration and effective policy stayed unchanged. All 787 workspace tests passed, as did the separate live Koi pipe test, strict Clippy and the four local release builds.

**Recheck after upgrades.** A vendor reinstall or update can overwrite a local backport. Inspect `pkg query '%n %At %Av' python312 py312-setuptools` and rerun the verifier after any replacement. The root-only deployment backup holds the originals, local packages and checks. From its `backports` directory run `python3.12 -IB verify.pyc / checks.json`, then repeat with `-O` and `-OO` before the verifier filename. All three modes passed under both privileged and ordinary accounts. The verifier checks the installed file hashes as well as behavior. A hash mismatch requires review of the replacement, even if a newer vendor version fixes the issue. Prefer compatible vendor fixes when available. Restoring the original archives also restores the affected behavior.

### FreeBSD backport reporting (28 December 2026)

**Current result.** The FreeBSD security preview reports **3 verified backport findings and 0 outstanding findings** across two package versions. The native audit still flags both versions. The [preview](../../crates/s2-adapter-freebsd/src/packages/security.rs) keeps the raw VuXML counts and checks every issue against [administrator-approved evidence](../adapters/freebsd.md#verifying-same-version-backports). All listed CVEs must be covered. Unidentified issues remain outstanding. Catalog review continues even for verified backports. There is no automatic security transaction or reboot.

| Installed package | Native issues | Verified backports | Outstanding |
|---|---:|---:|---:|
| `python312 3.12.16_1` | 2 | CVE-2025-15366, CVE-2025-15367 | 0 |
| `py312-setuptools 63.1.0_4` | 1 | CVE-2025-47273 | 0 |

**Deployment.** Built and checked all four release targets locally. Only the FreeBSD binary changed. Its deployed SHA-256 is `0a98b0907586765283ba872c021d0570fc426f03e6a6e817ae270e9925d407cf`. Rechecked the original and patched archives against the workstation build records. Installed a new root-owned manifest for the 12 tested files with SHA-256 `d223466d0e6b2785da7db0749cbbcebc4df6bb3ef2baa2076f1069f1d87130a5`. The FreeBSD machine only received deployment artifacts and ran evaluations. The service restarted with the same registration, policy and 167 effective ceilings. All 946 package records checked, package locks and repository configuration matched the previous deployment.

**Live verification.** With no manifest, the staged CLI reported all three issues outstanding. With a deliberately incorrect expected digest for one Python file, both Python issues remained outstanding and setuptools verified. The approved manifest restored all three verdicts without changing package files. The CLI, managed HTTP endpoint, MCP `s2_exec` and verified Koi fleet preview agreed. The reboot request stayed unavailable. Native package checksums and the independent IMAP, POP and setuptools behavioral checks passed at all three Python optimization levels.

**Regression checks.** Passed 791 workspace tests plus the live Koi pipe check, 164 reduced-feature tests, nine history tests, 11 packaging tests, four APT tests, Windows selectors in two shells, eight Node tests, formatting, strict Clippy and cross-target release checks. The FreeBSD HTTP and MCP regression probes passed.

**Scope.** Run `s2 run update.apply scope=security --dry-run --json` to recheck installed files. This verifies consistency with the approved build at review time. The trust decision and completeness of the file list belong to the administrator. A vendor replacement, changed file or newly listed CVE requires fresh review. The result covers the local VuXML package database only. Base-system advisories and future vendor replacements remain separate checks.

### Immediate correctness work

| Priority and package | Owner, scope and deletion | Dependencies, complexity and risk | Verification and exit |
|---|---|---|---|
| 0a · Prevent effects before a synchronous batch rejection (A01/A02) | Engine admission and shared MCP dispatcher. Reuse command tree and policy checks. Move delivery rejection ahead of invocation. | None, small. Earlier rejection changes when errors surface. | P1 records no calls. Supported point batches still produce receipts. Both MCP transports agree. |
| 0b · Require fresh service proof (A04) | Windows services. Remove pre-state substitution as evidence of convergence. Preserve native error and receipt shape. | None, small. More unverified results are expected. | Simulate failed final query, timeout, stopped target and confirmed restart. No stale successful result. |
| 0c · Stop false drift and false pruning (A09–A11) | Engine inventory and spec card parser. Guard incomplete snapshots, use host facts and volume totals directly, remove optimistic defaults. | None, medium. Old incomplete cards may now be queried. Incomplete comparisons can return an error. | P5–P7 show no false deletion, only necessary reads and no pruning from absent evidence. Valid empty baselines still work. |
| 0d · Fence worker lifetimes (A06/A13) | Engine manager and media display entry, independently. Add identity checks and terminal sender retirement using current locks and drop guards. | None, medium. Race around late joins or immediate new enrollment. | P3 and P8 pass the corrected expectations under repeated interleavings. No live worker after release. |
| 0e · Preserve failed and incomplete status (A03/A05/A24) | Receipt consumers, native update reducers and descriptor merge. Remove unconditional success and unsupported write claims. | None for truthful rendering and rejection. Coordinate any new wire status with WP2. Medium, older automation may see failure. | P2/P10 plus failed OS track and conflict fixtures. A denied or incomplete live operation is never called started or verified. |

### Foundational and consolidation packages

[WP0 Establish behavioral contracts](#wp0) · [WP1 One command admission path](#wp1) · [WP2 Make outcomes transport-independent](#wp2) · [WP3 Share the service lifecycle](#wp3) · [WP4 Resolve update scope and own job state](#wp4) · [WP5 Make finite work and subscription teardown explicit](#wp5) · [WP6 Preserve evidence and narrow acquisition](#wp6) · [WP7 Make support, policy and discovery agree](#wp7) · [WP8 Separate operator intent from native controls and registration](#wp8) · [WP9 Remove incidental duplication and verify release surfaces](#wp9)

<a id="wp0"></a>
#### WP0 · Establish behavioral contracts

**Objective and owner.** Extend the existing architecture, fixture and HTTP parity tests with reusable spies for P1–P10 and equalized caller profiles for A25. Test only through public entry points plus deterministic native seams. Move repeated fixture expectations to shared test support. No runtime layer.

**Dependencies and trade-off.** None. Medium effort, low compatibility risk. Keep OS-specific expected evidence in its own crate. Avoid snapshotting prose or timing-dependent sleep tests.

**Accept and complete.** A deliberately misreporting fake fails the expected assertion. Every immediate fix carries a failing-before and passing-after case. Run feature and release gates. Delete temporary fault scaffolding outside the suite.

<a id="wp1"></a>
#### WP1 · One command admission path

**Objective and owner.** Resolve A01, A02, A07, A14, A26 and the local limit in A19. Evolve `S2Command`, `ResourceRequest`, `OperationSpec`, `WatchSpec` and engine parser/context code. Add private normalized intent, effect list and delivery capabilities. Fold duplicate mutation visitors and ad hoc preview rewriting into one engine analysis. Keep GET, Local-only configuration and member restrictions explicit.

**Dependencies and trade-off.** WP0. Large. Previously ignored parameters become errors. Some batch/watch combinations must be documented as unsupported. Keep existing valid grammar and explicit-apply protection. Old unknown remote syntax must never be presumed safe by a token heuristic.

**Accept and complete.** Exhaustively classify variants, reject duplicate conflicting parameters and unsupported delivery before dispatch, cap concurrency and preserve results by index. Run real CLI, HTTP and MCP equivalents. Remove superseded web and fleet visitors once every caller consumes the common decision. No duplicate live execution for migration testing.

<a id="wp2"></a>
#### WP2 · Make outcomes transport-independent

**Objective and owner.** Resolve A03 and A18. Reuse `ReceiptOutcome`, `NamespaceReceipt`, `FleetFailureKind` and the current response envelope. Add a private outcome classifier, fleet summary and provider retry reason. Preserve kinds across command and structured peer calls. Replace renderer success defaults, text guessing and duplicate failure lists.

**Dependencies and trade-off.** WP0, coordinate effect metadata with WP1. Medium. Keep HTTP and v2 fields stable where possible. Treat CLI exit status, tool errors and partial-read semantics as observable changes. Version any incompatible representation deliberately.

**Accept and complete.** Demonstrate the same disposition for identical evidence with different wording and localization. Exercise mixed replies, failed-only, skipped-only and unknown future outcomes. Assert UI labels, CLI status, MCP error flag and unchanged typed payload details. Remove parallel predicates.

<a id="wp3"></a>
#### WP3 · Share the service lifecycle

**Objective and owner.** Resolve A04 and service-specific parts of A07/A09. Runtime owns inspection sequencing, plan, privilege/no-op order, convergence and receipts. Reuse `plan_service_impact`, `ServiceVerb` and the Linux injected run/read seam. Introduce the minimal native service port from section 6. Delete independent plan and receipt construction in the three providers.

**Dependencies and trade-off.** WP1 and WP2, with 0b independent. Large. Changes to public adapter methods must be coordinated across native crates, fixtures and embedders. Preserve SCM multi-step waits, init-specific start modes and advisory dependency evidence.

**Accept and complete.** One conformance table for all five verbs across three OS families, including dependency denial, disappearing service, timeout, no-op and restart. Compare pure plans and replayed receipts, never duplicate live mutations. Remove the old complete-workflow method in the coordinated cutover. Require opt-in native verification before claiming OS parity.

<a id="wp4"></a>
#### WP4 · Resolve update scope and own job state

**Objective and owner.** Resolve A05–A07 and update presentation in A03. Packages owns track requirements, job admission, terminal reduction, reboot permission and bounded progress. Reuse Linux planned commands, shared scope parser, suggestion re-resolution and update manager. Add resolved tracks, scoped generation handle and explicit dispatch-versus-proof state. Delete three nearly identical enrollment receipt builders and worker-owned success policy.

**Dependencies and trade-off.** WP1, WP2 and 0d. Run finite steps through WP5 as it becomes available. Large. Strict scope may reduce availability on platforms without security-only execution. Avoid inventing completion for asynchronous OS services. Do not silently persist or replay jobs.

**Accept and complete.** Every advertised scope has exact evidence or a specific rejection. Test APT with and without the narrow helper, atomic/declarative systems, pkg and OS tracks, USO plus optional winget, partial failure, busy, panic, stale generation and restart. Preview matches the resolved steps. No reboot follows ambiguous completion by default. Delete duplicate state reduction.

<a id="wp5"></a>
#### WP5 · Make finite work and subscription teardown explicit

**Objective and owner.** Resolve A08, A13, A17 and the media part of A18. Reuse `PowerActionScheduler`, pipeline sender retirement and prepared command capture. Extract a small neutral process helper only for equivalent finite operations. Add byte budgets, truncation/error reporting and cancellation. Keep media session protocols and native termination strategies separate. The scheduler records local claim and dispatch results.

**Dependencies and trade-off.** WP0 and 0d. WP2 for reporting. Medium to large, divisible into process, power and display changes. Hard deadlines can interrupt legitimate long managers. Configure limits by operation. A bounded direct-child wait is insufficient if descendants retain pipes.

**Accept and complete.** Synthetic children cover both full pipes, inherited handles, cancellation and abnormal exit. Drop the last subscription during acquisition, failure, lag and backoff. Check no hidden worker or leaked lease. Test local versus OS cancellation. Remove duplicate finite process loops only after native argument, environment and accepted-exit tests pass.

<a id="wp6"></a>
#### WP6 · Preserve evidence and narrow acquisition

**Objective and owner.** Resolve A09–A11 and A27. Move the five standard metric projections into one shared function over observed facts. Observation owners combine value, source status, identity and timing through existing `ObservationCoverage`, evidence, rules and typed reducers. Add a validity-bearing snapshot representation where necessary. Remove whole-host collection from simple projections and silent defaulting from comparisons and pruning.

**Dependencies and trade-off.** WP0 and 0c. Coordinate result changes with WP2. Medium. Baselines without validity metadata may require explicit rebaselining. Preserve distinction between unsupported, unmeasured, measured zero and empty. Do not retrofit missing history.

**Accept and complete.** Counting and fault probes pass through CLI, HTTP, fleet and replay. Test a complete baseline, loss and recovery without synthetic removals. Check per-source comparable identity, missing mDNS fields and stale GPU evidence. Require consistent GPU populations, measurement evidence and canonical storage units across all providers. Document baseline replacement and remove fallback comparisons that assume validity.

<a id="wp7"></a>
#### WP7 · Make support, policy and discovery agree

**Objective and owner.** Resolve A12, A14, A15 and A24. Extend Catalog source relationships only where stable. Retain `CapabilityAvailability`, `CapabilityPolicy` and transition generation. Add supported-verb facts, effective-permission projection and one serialized policy update owner. Remove backend label inference, redundant check, duplicate JS evaluator and lossy watch reconstruction.

**Dependencies and trade-off.** WP1, WP6 for evidence semantics. High coordination cost. Verify both feature-disabled and native-present builds. Do not expose protected metadata through denied descriptions. Explicitly define policy replacement and current-stream behavior before changing it.

**Accept and complete.** Exercise every verb against support, session, hardware and caller combinations. Reproduce P9/P10 with matching answers. Inject failed persistence and reload, tighten during active and quiet streams, and verify no stale generation delivers data under the chosen rule. Remove temporary projection code and document authoritative persistence semantics.

<a id="wp8"></a>
#### WP8 · Separate operator intent from native controls and registration

**Objective and owner.** Resolve A16, A21 and the local file acquisition portion of A26. Start with hostname and audio, leaving other desktop methods intact until justified. Host and Desktop contexts validate values. Providers select native targets. CLI retains setup consent and preview. Native supervisor discovery supplies the same scope and registration identity for installation, inspection, restart and removal. Reuse existing managed-path checks and native plan builders.

**Dependencies and trade-off.** WP1, WP2 and WP7. Large if all domains move at once. Split hostname, endpoint controls and startup into independently tested changes. Preserve current CLI names and native precision. Review public adapter changes together with WP3.

**Accept and complete.** Shared input cases yield the same intent or error. Tests prove missing and changed targets cannot be silently substituted. Reinstall and removal preserve unmanaged units. Test interrupted activation and report the actual successor state. Remove host-name branches from desktop and duplicated registration literals after all providers migrate.

<a id="wp9"></a>
#### WP9 · Remove incidental duplication and verify release surfaces

**Objective and owner.** Resolve remaining A19, A20, A22 and A23. Fleet owns any agreed WoL learning rule and bounded scheduling. Reuse the existing encoder and indexed worker patterns. Test release inventory against workflow, npm, Cargo staging and guides. Avoid a new release service or configuration generator.

**Dependencies and trade-off.** Encoding and docs are independent. Schedule consolidation after WP1/WP2. WoL learning requires an explicit retention and trust decision. Small to medium. Changing implicit persistence or release scripts has higher operational risk than deleting local glue.

**Accept and complete.** Demonstrate byte equality, bounded work, deterministic ordering, no verified downgrade and equal cache semantics across chosen surfaces. Run offline publication and launcher tests including i686. Remove superseded helpers, correct onboarding references and leave no unowned transitional path.

### Sequencing, rollback and stop conditions

* Run WP0 and the five immediate fixes first. Start WP1, WP2 and WP6 independently. WP3 and WP4 can then proceed by domain. WP5 can begin against scripted workers early. WP7 precedes broad control migrations. WP9 has no reason to delay correctness fixes.
* Land behavioral tests before extraction. Compare old and new pure planning with recorded synthetic facts, switch one operation at a time, then delete the redundant branch. Revert the particular package if a new plan changes target identity, grants, scope or proof level unexpectedly. Do not use dual dispatch or permanent compatibility shims.
* Optional work includes durable update evidence across process death, further compositor splitting and generalized scheduling. Require a demonstrated use case, lifecycle cost and recovery model first. Stop abstracting once adding a provider requires only native facts, actions and fixtures, and shared failure tests pass unchanged.

<a id="preserve"></a>
## 10. Areas that should remain unchanged

* The single local binary, nine crates, ten domain owners and compile-time platform selection. Do not introduce a runtime plugin registry, extra daemon, new mandatory database, generic event bus or universal backend trait.
* Catalog identity, typed v2 resource envelope, policy-scoped LinqR compiler, caller-specific discovery, veiling, keyed reconciliation and bounded windows. Keep query mechanics upstream. Preserve native observation, evidence and cancellation in S².
* Service impact graph, evidence-based health, readiness rules, power checkpoint conflict detection and verified rollback. The last is the strongest existing precedent for a generic invoker.
* Native differences that change correctness. Examples include FreeBSD ARC and pool accounting, SCM dependent enumeration, Unix supervisor semantics, immutable distributions, portal consent, display topology, hardware encoding and OSS limitations. Keep native handles, errors and selection close to those mechanisms.
* The shared MCP dispatcher, one primary HTTP query flow, explicit member verification with no downgrade, scoped self execution and separate untrusted upstream. A different transport should inherit the same authorization and outcome tests.
* Demand-driven media, graph validation, private finite streams, exact sharing keys, optional journals, no idle demo service, static web assets and strict privacy defaults. Preserve local/CI-only builds, synthetic test data and pinned release verification.

<a id="limits"></a>
## 11. Open questions and limitations

| Decision still needed | Recommended default pending a product decision |
|---|---|
| What does a mixed fleet result mean for automation? | Fail a mutation when any requested action fails. Preserve successful replies. Expose partial reads explicitly and distinguish a skipped target from a failed one. |
| Can security or firmware scope expand to a provider's broad update channel? | Refuse an unrepresentable narrow request. Show the broader plan only as a separately chosen intent. |
| What survives an interrupted action? | Report uncertain dispatch and re-observe native state. Never automatically replay irreversible work. Define the retention need before adding a durable job store. |
| Does an active stream survive a policy tightening? | Invalidate affected leases and require reauthorization before further publication. Decide whether to close or rebaseline when visibility changes. |
| Which process owns cancellation, restart and cache learning? | Bind tasks to the current instance or proven registration. Require separate explicit intent for system-wide abort. Learn only from complete, approved identity evidence. |
| Must old snapshots remain comparable? | Reject or rebaseline unverifiable sources. Specify schema and migration decisions before changing serialized output. |
| Which guarantees must reach native CI? | Prioritize Windows restart readback, Linux init and seat combinations, FreeBSD OSS and dual update tracks, startup replacement and suspended device teardown. |

This repository-wide review uses representative execution traces and fault injection. Native tool versions, actual manager filtering, long-running memory use, mixed-version peer behavior and hardware cleanup latency remain unverified. The display observation demonstrates reuse of a terminal entry. Production hang rates were not measured. The job probe deliberately exercised a public handle beyond its intended lifetime. Historical release commits often combine several changes. No claim about developer intent or defect incidence follows from file counts.

**Completion criterion for the proposed architecture.** A provider should add its own evidence, native operation and fixture. It should receive the product's validation, authorization, lifecycle and outcome tests automatically. A change to a universal guarantee should alter one owning rule and its expectations. A change to a native mechanism should leave generic callers untouched.
