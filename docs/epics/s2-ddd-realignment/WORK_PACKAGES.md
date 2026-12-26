# Work Packages: S² Greenfield DDD Realignment

Read [README.md](README.md) and [LEDGER.md](LEDGER.md) before starting any work package. Execute work packages **in order within the authorized wave** and **stop at the wave's Coordinator Gate**.

---

## Standard Verification Suite (Run at Every Gate)

```powershell
cargo test --workspace --locked
cargo test -p s2-engine --no-default-features --locked
cargo test -p s2-engine --features history --locked history
cargo test -p s2-engine --test verify_rules --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p s2-engine --no-default-features --all-targets --locked -- -D warnings
cargo clippy -p s2-cli --target x86_64-unknown-linux-musl --locked -- -D warnings
cargo clippy -p s2-cli --target x86_64-unknown-freebsd --locked -- -D warnings
```
*(One existing Windows test requiring a live SYSTEM Koi service may remain ignored; zero failures and zero Clippy warnings are mandatory.)*

---

# Wave 1 — Crate Extraction & Bounded-Context Spec Foundation

## `WP-R1.1` — Extract `crates/s2-media` Out of `s2-engine`

- **Goal:** Separate the ~12,000-LOC real-time media/DSP/fMP4/compositing engine from core telemetry/query execution by creating a dedicated `#![forbid(unsafe_code)]` workspace crate **`crates/s2-media`**.
- **Concrete Deliverables:**
  1. Add `"crates/s2-media"` to workspace `members` and `s2-media = { path = "crates/s2-media" }` to `[workspace.dependencies]` in root `Cargo.toml`.
  2. Move from `crates/s2-engine/src/` into `crates/s2-media/src/`:
     - `display.rs` (3,228 LOC)
     - `dsp.rs` (1,146 LOC)
     - `fmp4.rs` (1,531 LOC)
     - `pipeline/*` (all pipeline files including `model.rs`, `audio.rs`, `wav.rs`, `file_mp4.rs`, `video_mp4.rs`, `image_worker.rs`, `images.rs`, `streams.rs`, `encoders.rs`, `mod.rs`, `tests.rs`)
     - Media adapter trait/session types (`AudioEncoderSession`, `VideoEncoderSession`, `DisplayCaptureSession`, `MediaFileReaderSession`, `EncodedAudioChunk`, `EncodedVideoChunk`, `RawDisplayImage`, `RawAudioChunk`, `AudioCaptureInfo`, `HardwareAccel`, etc. — keep clean trait boundaries so `s2-adapter-*` and `s2-engine` depend on `s2-media` cleanly without circular deps).
  3. Make `s2-media` an **optional** dependency of `s2-engine` activated strictly by `feature = "media"` (move `linqr-fs` media dependency into `s2-media` as appropriate while keeping `s2-web`'s opt-in policy hot-reload `linqr-fs` intact).
  4. Keep `s2-engine` compiling cleanly under both default features and `--no-default-features` (zero `s2-media` symbols or crates in `--no-default-features` dependency tree).
  5. Re-export only what `s2-web`/`s2-cli` currently consume under `#[cfg(feature = "media")]` (or wire `s2-web`/`s2-cli` directly to `s2-media`).
- **Verification:**
  - `cargo test -p s2-media --locked` passes (including moved pipeline/DSP/fMP4/display tests).
  - `cargo tree -p s2-engine --no-default-features -e normal` contains zero `s2-media`.
  - Full Standard Verification Suite passes.

## `WP-R1.2` — Bounded-Context `s2-spec::context::*` Vertical Modules & Composed `Catalog`

- **Goal:** Establish the true DDD core inside `s2-spec` — 10 vertical bounded-context modules that each own their types, canonical `system.*` resource nodes, justified monikers, `LinqR` `Queryable` schemas, and default policy ceilings — composed by `s2-spec::catalog::Catalog`.
- **Concrete Deliverables:**
  1. Create `crates/s2-spec/src/context/` with 10 bounded-context modules:
     - `host.rs` (`system.host`, `.name`, `.uptime`, `.card`, `.audit` · monikers: `hostname`, `card`, `doctor`)
     - `compute.rs` (`system.compute.{cpu,gpu,memory}` + inventories/acceleration · monikers: `cpu`, `gpu`, `memory`)
     - `storage.rs` (`system.storage`, `.volume`, `.volume.inventory`, `.drive.health` · **no `volume` moniker**)
     - `device.rs` (`system.device`, `.inventory`, `/k.exports`)
     - `runtime.rs` (`system.process`, `system.service`, `system.session`, `system.substrate` + inventories/dependencies/actions)
     - `network.rs` (`system.network.socket`, `.inventory`, `system.peer`, `.inventory` · moniker: `socket`)
     - `power.rs` (`system.power`, `.battery`, `.wake_on_lan`, `system.thermal` · moniker: `battery`)
     - `packages.rs` (`system.package`, `.inventory`, `.updates`, `.manager`, `.suggestion`, actions, `system.update`)
     - `desktop.rs` (`system.audio.{playback,recording}`, `system.display`, `system.console`, `system.appearance`, `system.clipboard`, `system.clock` · monikers: `playback`, `recording`)
     - `meta.rs` (`system.capability`, `system.condition`, `system.metric`, `system.diagnostics`, `system.events`)
  2. Each context module exports a `pub const MODULE: ContextModule` declaring:
     - `name: &'static str`
     - `nodes: &'static [ResourceNode]` (each with canonical `path`, `shape`, `value_type`, `verbs`, `sensitivity`, `default_policy`, `summary`, optional `schema: fn() -> &'static linqr::entity::Schema`)
     - `monikers: &'static [MonikerSpec]` (strictly 1-to-1 `(alias, canonical_prefix)`)
  3. Create `crates/s2-spec/src/catalog.rs` composing all 10 `ContextModule`s into `Catalog`:
     - `Catalog::resolve_path(&str)` — resolves canonical `system.*`, automatic first-level heads (`strip_prefix("system.")`), and the **10** allowed nested monikers. Rejects overlaps and plural shorthands.
     - `Catalog::lookup(canonical: &str) -> Option<&'static ResourceNode>`
     - `Catalog::policy_key(node) -> &'static str` (returns `node.path` — canonical `system.*`!)
     - `Catalog::suggest_removed(token: &str) -> Option<&'static str>` — **error-only** hint table for retired v1 aliases (`services`, `processes`, `devices`, `sockets`, `batteries`, `thermals`, `conditions`, `packages`, `updates`, `lan`, `volume`, `ps`, `ram`, `vram`, `caps`, `ns`, `screen`, `clip`, `time`, `net`, `pkg`, `tty`, `wtf`). Never accepted as valid syntax!
  4. Add unit tests in `s2-spec` proving:
     - Every node across all 10 modules has a unique canonical `system.*` path.
     - Zero collisions across `{first-level heads}` ∪ `{10 nested monikers}` ∪ `{verbs}` ∪ `{scopes}`.
     - Zero plural shorthands and zero `volume` root moniker in `Catalog`.
     - Every moniker expands idempotently and deterministically.
  5. **Temporary Wave 1–2 bridge:** Keep existing `domains.rs`, `namespace.rs`, `manifest.rs` re-exports compiling *strictly until Wave 3 deletes them*, so Wave 2 can reorganize the OS adapters cleanly without a broken build.
- **Verification:** `cargo test -p s2-spec --locked` + Standard Verification Suite.

## `WP-R1.3` — Decompose `PlatformAdapter` into Per-Context Adapter Traits

- **Goal:** Break the 683-line `PlatformAdapter` God-trait in `crates/s2-engine/src/adapter/platform.rs` into focused per-bounded-context traits so every OS adapter implements clean, cohesive traits with zero giant trait blocks.
- **Concrete Deliverables:**
  1. Split `PlatformAdapter` into focused traits (living cleanly in `crates/s2-engine/src/adapter/` or `s2-spec` where appropriate — keep `s2-spec` dependency-free of runtime/tokio):
     - `HostAdapter` (`info`, `host_facts`, `setup_check`, `setup_apply`, `suggestions`)
     - `ComputeAdapter` (`memory_pools`, `gpu_acceleration` / compute facts)
     - `StorageAdapter` (`storage_volumes`, `drive_health`)
     - `DeviceAdapter` (`devices`)
     - `RuntimeAdapter` (`processes`, `services`, `service_dependencies`, `service_verb`, `wait_service_event`, `sessions`, `session_lock`, `substrate_info`, `substrate_restart`)
     - `NetworkAdapter` (`sockets`, `wol_nics`)
     - `PowerAdapter` (`power_status`, `power_telemetry`, `power_readiness`, `power_action`, `battery_readings`, `thermal_readings`, `diagnostics`)
     - `PackagesAdapter` (`packages`, `package_updates`, `package_managers`, `package_action`, `system_update_status`, `system_update_action`)
     - `DesktopAdapter` (`audio_*`, `display_*`, `console_*`, `appearance_*`, `clipboard_*`, `clock_*`, `wait_namespace_event`)
     - `MetaAdapter` (`capability_descriptors`, `events`, `wait_events`)
     - `MediaAdapter` (under `#[cfg(feature = "media")]`: audio capture/encode, display capture/encode, media file reader)
  2. Define a thin `pub trait SystemAdapter: HostAdapter + ComputeAdapter + StorageAdapter + DeviceAdapter + RuntimeAdapter + NetworkAdapter + PowerAdapter + PackagesAdapter + DesktopAdapter + MetaAdapter + Send + Sync + 'static` (plus `+ MediaAdapter` under `feature = "media"`) with a blanket `impl<T> SystemAdapter for T where ...` so adapters just implement the 10–11 clean traits!
  3. Update `FixtureAdapter` and the three OS adapters (`s2-adapter-windows`, `s2-adapter-linux`, `s2-adapter-freebsd`) to implement the decomposed traits.
- **Verification:** Full Standard Verification Suite passes.

### **Gate-R1** — Stop for Coordinator Review
Update [LEDGER.md](LEDGER.md) (`WP-R1.1`..`WP-R1.3` → `NEEDS_REVIEW`, `Gate-R1` → `READY`), record exact LOC deltas and test counts, and stop.

---

# Wave 2 — OS Adapter Demolition & Vertical Realignment

## `WP-R2.1` — `s2-adapter-windows` Vertical Realignment

- **Goal:** Demolish `crates/s2-adapter-windows/src/namespaces.rs` (4,097 LOC) and trim `lib.rs` (1,753 LOC) into thin module wiring + bounded-context modules implementing the decomposed traits from `WP-R1.3`.
- **Concrete Deliverables:**
  1. Split `namespaces.rs` and overloaded parts of `lib.rs` into vertical context modules (target ≤ 800–1,000 LOC per file where natural):
     - `audio.rs`, `appearance.rs`, `clipboard.rs`, `clock.rs`, `console.rs` (or `desktop/` submodule alongside `display.rs`)
     - `power.rs`, `battery.rs` (with `battery_ffi.rs`), `thermal.rs`
     - `session.rs`, `substrate.rs`
     - Existing `host.rs`, `memory.rs`, `storage.rs`, `devices.rs`, `processes.rs`, `services.rs`, `sockets.rs`, `packages.rs`, `events.rs`, `setup.rs`, `media.rs` wired cleanly to their per-context trait impls.
  2. **Delete `crates/s2-adapter-windows/src/namespaces.rs` completely.**
  3. Keep every Windows Adapter Lesson intact (DXGI VRAM dedup, `NtQuerySystemInformation`, SetupAPI/CfgMgr32, reverse-BFS SCM blast radius, zero PowerShell/WMIC subprocesses, native Koi pipe check).
- **Verification:** `cargo test -p s2-adapter-windows --locked` + Standard Verification Suite.

## `WP-R2.2` — `s2-adapter-linux` Vertical Realignment

- **Goal:** Demolish `crates/s2-adapter-linux/src/namespaces.rs` (5,786 LOC) into clean bounded-context modules implementing the decomposed traits from `WP-R1.3`, preserving `#![forbid(unsafe_code)]`.
- **Concrete Deliverables:**
  1. Split `namespaces.rs` into vertical context modules:
     - `audio.rs`, `clock.rs`, `clipboard.rs`, `appearance.rs` (alongside existing `desktop/*` and `console.rs`)
     - `power.rs`, `battery.rs`, `thermal.rs` (alongside `heat.rs`)
     - `session.rs`, `substrate.rs`
     - Wire existing `host.rs`, `memory.rs`, `storage.rs`, `devices.rs`, `processes.rs`, `services.rs`, `sockets.rs`, `packages.rs`, `events.rs`, `setup.rs`, `media.rs` directly to their per-context trait impls.
  2. **Delete `crates/s2-adapter-linux/src/namespaces.rs` completely.**
  3. Preserve `#![forbid(unsafe_code)]` and all Linux Adapter Lessons (Btrfs dedup, `dm-*` slave traversal, `0x10de`-gated `nvidia-smi`, honest unprivileged socket ownership, musl static build).
- **Verification:** Linux musl strict Clippy (`cargo clippy -p s2-cli --target x86_64-unknown-linux-musl --locked -- -D warnings`) + Standard Verification Suite.

## `WP-R2.3` — `s2-adapter-freebsd` Vertical Realignment

- **Goal:** Demolish `crates/s2-adapter-freebsd/src/namespaces.rs` (2,208 LOC) into clean bounded-context modules implementing the decomposed traits from `WP-R1.3`.
- **Concrete Deliverables:**
  1. Split `namespaces.rs` into vertical context modules (`audio.rs`, `clock.rs`, `clipboard.rs`, `appearance.rs`, `display.rs`, `console.rs`, `power.rs`, `battery.rs`, `thermal.rs`, `session.rs`, `substrate.rs`) and wire existing context files directly to their per-context trait impls.
  2. **Delete `crates/s2-adapter-freebsd/src/namespaces.rs` completely.**
- **Verification:** FreeBSD strict Clippy (`cargo clippy -p s2-cli --target x86_64-unknown-freebsd --locked -- -D warnings`) + Standard Verification Suite.

### **Gate-R2** — Stop for Coordinator Review
Update [LEDGER.md](LEDGER.md) (`WP-R2.1`..`WP-R2.3` → `NEEDS_REVIEW`, `Gate-R2` → `READY`), confirm zero `namespaces.rs` files remain in any adapter, and stop.

---

# Wave 3 — Engine Unification: Collapse 3 Eras Into 1

## `WP-R3.1` — Unified `Catalog`-Driven Parser & Zero-Overlap Grammar

- **Goal:** Rewrite `crates/s2-engine/src/linq_parser/` (4,008 LOC) around `s2_spec::catalog::Catalog`, eliminating Era-1 `CanonicalDomain`, `TIER0_MONIKERS`, plural shorthands, `volume` root moniker, and `lan/` scope.
- **Concrete Deliverables:**
  1. Parse every resource target strictly via `Catalog::resolve_path(...)`:
     - Canonical `system.*` paths, first-level heads, and the **10** allowed nested monikers only.
     - Slash keys (`service/nginx.restart`, `playback/dac-0.volume`, `battery/pack-0.charge`) and bracketed dotted keys (`condition[thermal.pressure].severity`, `metric[cpu.total]`).
     - `.inventory` is the sole enumeration suffix for keyed families; plural leaves exist only where they are canonical unkeyed tables/streams (`thermal.readings`, `power.inhibitors`, `package.updates`, `clipboard.formats`, `diagnostics`, `events`).
  2. Retire `lan/` scope completely — only `this` (implicit local) and `fleet/<target>` / `fleet/all` exist.
  3. On unknown resource or scope, consult `Catalog::suggest_removed(...)` to emit a crisp 1-turn error hint (e.g. `services` → `service.inventory`, `batteries` → `battery.inventory`, `lan/all` → `fleet/all`, `volume` → `storage.volume`).
  4. On filtering a `Root` (`One`) summary with a field that belongs to its `.inventory` schema (e.g. `s2 service where status=down`), reject cleanly with: `unknown field 'status' on system.service — did you mean 'service.inventory where status=down'?`.
  5. Shrink and modularize `linq_parser/` cleanly (no legacy domain-vs-namespace branching or `looks_like_namespace_token` heuristics).
- **Verification:** Parser unit tests covering canonical paths, all 10 monikers, hard rejection + hints for every retired alias/plural, and `Root`-vs-`Inventory` field suggestions.

## `WP-R3.2` — Collapse `query_exec.rs` + `namespace_exec.rs` + `resources.rs` into Per-Context Engine Handlers

- **Goal:** Delete all three stacked Era dispatchers (`query_exec.rs` 1,051 LOC, `namespace_exec.rs` 1,402 LOC, `resources.rs` 1,425 LOC) and build **one** unified `Engine::execute(ResourceRequest)` pipeline dispatching to 10 vertical context modules.
- **Concrete Deliverables:**
  1. Create `crates/s2-engine/src/context/` with 10 focused execution modules (`host.rs`, `compute.rs`, `storage.rs`, `device.rs`, `runtime.rs`, `network.rs`, `power.rs`, `packages.rs`, `desktop.rs`, `meta.rs`) + `mod.rs` dispatcher.
  2. Single execution pipeline for every request:
     - Resolve `ResourcePath` via `Catalog`
     - Check single canonical `CapabilityPolicy` key (`node.path`, e.g. `system.service.inventory`, `system.audio.playback.volume` — zero `system.telemetry.*` keys!) + LinqR `Permit` / `Guard` / `Veil`
     - Execute context handler → typed `LinqR` query / scalar read / control write / action receipt / watch
  3. Derive `codec.rs`, `describe`, `ask.rs`, and `mcp.rs` entity/resource tables **directly from `Catalog`** — zero parallel hand-maintained entity lists!
  4. **Delete completely:** `query_exec.rs`, `namespace_exec.rs`, `resources.rs`, `resource_models.rs` (folded cleanly into `s2-spec::context::*`).
  5. Preserve all 5 formal LinqR `#[rules]` proofs in `verify_rules.rs` and zero-leak tracing (`linqr-tracing`) sentinel tests.
- **Verification:** `cargo test -p s2-engine --locked`, `--no-default-features`, `--features history`, and `verify_rules`.

## `WP-R3.3` — Unified Watch, History, Fleet Execution & Final `s2-spec` Demolition

- **Goal:** Remove the last transitional Era-1/Era-2 types from `s2-spec` and wire `watch/`, `history.rs`, and `fleet_exec.rs` directly to the unified `ResourcePath` / `Catalog` model.
- **Concrete Deliverables:**
  1. Update `s2-engine/src/watch/{mod,inventory,events,media}.rs`, `history.rs`, and `fleet_exec.rs` to operate solely on canonical `ResourcePath` / `Catalog` (zero `CanonicalDomain` references).
  2. **Delete transitional Era-1/Era-2 monoliths from `s2-spec`:**
     - Delete `crates/s2-spec/src/domains.rs` (1,747 LOC)
     - Delete `crates/s2-spec/src/namespace.rs` (2,932 LOC) and `TIER0_MONIKERS`
     - Delete `crates/s2-spec/src/manifest.rs` (259 LOC flat string table — replaced by `context/*` + `catalog.rs`)
     - Delete `crates/s2-spec/src/schema.rs` (791 LOC — schemas now live inside their owning `context/*` module!)
     - Clean up `s2-spec/src/policy.rs` so all default rules use canonical `system.*` paths (zero `system.telemetry.*` keys).
  3. Verify `rg "CanonicalDomain|TIER0_MONIKERS|system\.telemetry\." crates/s2-spec crates/s2-engine` returns **0 matches**.
- **Verification:** Full Standard Verification Suite passes.

### **Gate-R3** — Stop for Coordinator Review
Update [LEDGER.md](LEDGER.md) (`WP-R3.1`..`WP-R3.3` → `NEEDS_REVIEW`, `Gate-R3` → `READY`), report exact LOC reduction across `s2-spec` and `s2-engine`, and stop.

---

# Wave 4 — Surfaces Unification: Fleet, Web, MCP & CLI

## `WP-R4.1` — `s2-fleet` Modularization & Pure v2 Wire Contract

- **Goal:** Decompose `s2-fleet/src/koi.rs` (2,549 LOC) and `lib.rs` (1,955 LOC) into cohesive modules and drop all Era-1 `CanonicalDomain` wire payloads in favor of the single canonical v2 `ResourceWireQuery` (`system.*` paths).
- **Concrete Deliverables:**
  1. Split `s2-fleet/src/` into focused modules (`discovery.rs`, `trust.rs`, `relay.rs`, `fanout.rs`, `card.rs`, `http_client.rs`, `advertise.rs`, `member.rs`, `lib.rs`).
  2. Speak only canonical `system.*` paths on HTTP fleet fan-out and `koi-wire` member IPC (no `version: 1` vs `version: 2` protocol branching).
  3. Preserve all Koi 2.2 integration invariants (canonical `KOI_URL`/`KOI_DISABLED`/`KOI_TOKEN_FILE`, pure-Rust `koi-wire` member IPC, Windows SID verification, zero `curl` subprocesses, zero C/TLS deps).
- **Verification:** `cargo test -p s2-fleet --locked` + Standard Verification Suite.

## `WP-R4.2` — `s2-web` & `MCP` Pure v2 Unification

- **Goal:** Eliminate dual v1/v2 branching across HTTP routes, embedded Web Console UI, and stdio/HTTP MCP.
- **Concrete Deliverables:**
  1. Simplify `s2-web/src/routes/query.rs`, `meta.rs`, `watch.rs`, `fleet.rs`, `auth.rs`, and `console_ui.rs` to speak **one** canonical wire format (`POST /api/v1/s2` accepts either `{"cmd": "..."}` or `{"resource": "system....", "wire_query": ...}` — zero `version: 1` legacy branches, zero `CanonicalDomain`).
  2. Update `/api/v1/codec` and `/api/v1/proto/{resource}` to resolve strictly through `Catalog`.
  3. Update `s2-engine/src/mcp.rs` and `s2-cli/src/mcp.rs` so `s2_discover` and `s2_exec` operate purely on canonical `Catalog` paths + 10 monikers with caller-ring veiling preserved.
  4. Update embedded Web Console UI queries (`console_ui.rs` / HTML/JS) to use canonical paths (`service.inventory`, `battery.inventory`, `playback.inventory`, `fleet/all ...`).
- **Verification:** `cargo test -p s2-web --locked` + live stdio/HTTP MCP parity tests + Standard Verification Suite.

## `WP-R4.3` — `s2-cli` Shape-Driven Unified Renderer & Clean Operator UX

- **Goal:** Collapse `render/domains.rs` (1,483 LOC) + `render/namespaces.rs` (410 LOC) into one unified shape-driven renderer and align every CLI help/pulse/setup/explain example to the zero-overlap grammar.
- **Concrete Deliverables:**
  1. Replace `render/domains.rs` and `render/namespaces.rs` with clean shape-driven modules (`render/{summary,inventory,receipt,card,doctor,explain,tables,mod}.rs`).
  2. Update `s2` bare pulse, `s2 help` (keeping the clean 4-group intent help), `s2 explain`, `s2 setup`, and CLI hints to use only valid canonical paths and the 10 allowed monikers (zero plurals like `batteries`/`thermals`/`services`, zero `lan/`, zero `volume`).
  3. Ensure `s2 describe <moniker>` displays both the moniker and canonical path clearly (e.g. `playback.volume (canonical: system.audio.playback.volume)`).
  4. Verify `rg "CanonicalDomain|TIER0_MONIKERS|system\.telemetry\." crates/` returns **0 matches across the entire workspace**.
- **Verification:** `cargo test -p s2-cli --locked`, `cargo test -p s2-cli --features history --locked`, + Standard Verification Suite.

### **Gate-R4** — Stop for Coordinator Review
Update [LEDGER.md](LEDGER.md) (`WP-R4.1`..`WP-R4.3` → `NEEDS_REVIEW`, `Gate-R4` → `READY`), verify zero legacy ghosts across all 9 crates, and stop.

---

# Wave 5 — Architectural Proofs, Documentation Rewrite & `v0.3.0` Release Readiness

## `WP-R5.1` — Architecture Boundary Tests, Clean-Slate Policy & Security Audit

- **Goal:** Lock in the greenfield DDD architecture permanently with automated boundary tests so technical debt cannot creep back in.
- **Concrete Deliverables:**
  1. Add **`crates/s2-engine/tests/architecture_boundaries.rs`** enforcing:
     - **Bounded-context completeness:** every node in `Catalog` has a valid `system.*` path, shape, policy default, `describe` output, and fixture/provider path.
     - **Grammar purity:** zero collisions across first-level heads, the exact 10 nested monikers (`hostname`, `card`, `doctor`, `cpu`, `gpu`, `memory`, `socket`, `playback`, `recording`, `battery`), verbs, and scopes; `volume` and plural shorthands (`services`, `processes`, `devices`, `sockets`, `batteries`, `thermals`, `conditions`, `packages`, `updates`) are rejected with actionable hints; `lan/` is rejected with a `fleet/` hint.
     - **Zero-ghost scan:** source scan of `crates/` confirming zero `CanonicalDomain`, zero `TIER0_MONIKERS`, zero `system.telemetry.`, zero `Permit::unrestricted()`, and zero monolithic `namespaces.rs` in adapters.
     - **Crate boundary & purity:** `#![forbid(unsafe_code)]` present on `s2-spec`, `s2-media`, `s2-engine`, `s2-fleet`, `s2-web`, `s2-cli`, and `s2-adapter-linux`.
     - **Dependency purity:** default CLI/engine builds contain zero `rusqlite`/`sqlite`/`openssl`/`aws-lc`/`cmake`; `--no-default-features` engine contains zero `s2-media`.
  2. Verify all 5 formal `linqr/verify` rules in `verify_rules.rs` and zero-leak `linqr-tracing` tests pass.
- **Verification:** `cargo test -p s2-engine --test architecture_boundaries --locked` + Full Standard Verification Suite.

## `WP-R5.2` — Full Public Documentation Rewrite & 3-OS Release Verification (`0.3.0`)

- **Goal:** Bring all public documentation, examples, and manifests into 100% alignment with the greenfield DDD architecture and verify 3-OS release builds.
- **Concrete Deliverables:**
  1. Refresh all public documentation (zero stale plural commands, zero `lan/`, zero `volume` moniker, zero v1/v2 dual-protocol caveats):
     - `README.md`, `VISION.md`, `CONTINUATION.md`, `CONTRIBUTING.md`, `SECURITY.md`
     - `docs/QUICKSTART.md`, `docs/HOWTO.md`, `docs/CODEC.md`
     - `docs/namespaces/STANDARD.md`, `docs/namespaces/MANIFEST.md` (auto-verified against `Catalog`!), `docs/namespaces/USAGE.md`
     - Remove or clearly archive old pre-realignment migration notes in `docs/namespaces/README.md`
     - `docs/adapters/{README,windows,linux,freebsd,ADAPTER_PLAYBOOK}.md`
  2. Bump workspace version in root `Cargo.toml` to `0.3.0` (keep `linqr* = "0.3.0"` and `koi-wire = "2.2.0"` from crates.io — zero Git deps).
  3. Verify all relative Markdown links resolve (0 broken links).
  4. Run full 3-OS release build and SHA256SUMS verification (`.\scripts\build-release.ps1 -Check` or Windows + Linux musl + FreeBSD release builds).
- **Verification:**
  - Full Standard Verification Suite (all tests + 3-OS strict Clippy)
  - `cargo test -p s2-cli --features history --locked`
  - 3-OS release builds (`s2-windows-x86_64.exe`, `s2-linux-x86_64-musl`, `s2-freebsd-x86_64`) + `SHA256SUMS.txt`
  - All relative Markdown links verified

### **Gate-R5** — Final Coordinator Sign-Off
Update [LEDGER.md](LEDGER.md) (`WP-R5.1`..`WP-R5.2` → `NEEDS_REVIEW`, `Gate-R5` → `READY`) with final workspace LOC scorecard and 3-OS verification summary. **Do NOT commit, tag, or push** — stop for Coordinator review and release.
