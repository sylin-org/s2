# Epic: S² Greenfield DDD Realignment (`s2-ddd-realignment`)

- **Target Release:** `S²:Prelude v0.3.0` (pre-1.0 greenfield break-and-rebuild)
- **Baseline:** `s2` `main` @ `437347a` (`v0.2.0`, 153,853 Rust LOC across 8 crates, crates.io `linqr 0.3.0` + `koi-wire 2.2.0`)
- **Siblings:** `LinqR` (`v0.3.0`) and `koi` (`v2.2.0`) are **read-only dependencies** — never modify sibling repositories.

---

## 1. Mission & Non-Negotiable Architecture Rules

S² currently carries **three historical eras stacked on top of each other**:
1. **Era 1 (v1 flat domains):** `s2-spec/src/domains.rs` (1,747 LOC) + `schema.rs` (791 LOC) + `s2-engine/src/query_exec.rs` (1,051 LOC) + `s2-cli/src/render/domains.rs` (1,483 LOC) + `system.telemetry.*` policy keys.
2. **Era 2 (Tier-0 namespaces):** `s2-spec/src/namespace.rs` (2,932 LOC with 50 overlapping `TIER0_MONIKERS`) + `s2-engine/src/namespace_exec.rs` (1,402 LOC) + monolithic adapter `namespaces.rs` files (**12,091 combined LOC** across Linux/Windows/FreeBSD).
3. **Era 3 (v2 catalog glue):** `s2-spec/src/manifest.rs` (259 LOC flat string table) + `s2-engine/src/resources.rs` (1,425 LOC string-bridging dispatcher) + ~12,000 LOC of A/V media/DSP/fMP4 server code living inside `s2-engine`.

Because S² is in **S²:Prelude (pre-1.0)**, this epic executes a **clean break-and-rebuild** with **zero backwards-compatibility shims, zero dual v1/v2 wire paths, zero overlapping aliases, and zero plural shorthands**.

### Architectural Invariants (Enforced by `architecture_boundaries.rs` in Wave 5)

1. **Vertical Bounded Contexts Everywhere:**
   Every OS subsystem is a self-contained vertical slice across `s2-spec`, `s2-engine`, and `s2-adapter-{windows,linux,freebsd}`:

   | # | Bounded Context | Canonical Root(s) | Nested Monikers Allowed |
   | --- | --- | --- | --- |
   | 1 | `host` | `system.host` (`.name`, `.uptime`, `.card`, `.audit`) | `hostname`, `card`, `doctor` |
   | 2 | `compute` | `system.compute.{cpu,gpu,memory}` | `cpu`, `gpu`, `memory` |
   | 3 | `storage` | `system.storage` (`.volume`, `.drive.health`) | *(none — `volume` dropped!)* |
   | 4 | `device` | `system.device` (`.inventory`, `/k.exports`) | *(none)* |
   | 5 | `runtime` | `system.process`, `system.service`, `system.session`, `system.substrate` | *(none)* |
   | 6 | `network` | `system.network.socket`, `system.peer` | `socket` |
   | 7 | `power` | `system.power` (`.battery`, `.wake_on_lan`), `system.thermal` | `battery` |
   | 8 | `packages` | `system.package`, `system.update` | *(none)* |
   | 9 | `desktop` | `system.audio.{playback,recording}`, `system.display`, `system.console`, `system.appearance`, `system.clipboard`, `system.clock` | `playback`, `recording` |
   | 10 | `meta` | `system.capability`, `system.condition`, `system.metric`, `system.diagnostics`, `system.events` | *(none)* |

2. **Isolated Media Crate (`crates/s2-media`):**
   Real-time audio DSP/FFT, display image ladders, WAV/fMP4 muxing, and media compositing pipelines live in a dedicated `#![forbid(unsafe_code)]` workspace crate **`crates/s2-media`** (optional dependency of `s2-engine` behind `feature = "media"`). Core `s2-engine --no-default-features` compiles with zero media code.

3. **Composed `Catalog` (Inverted Ownership — No Central God-Table):**
   Each of the 10 bounded contexts in `s2-spec::context::*` exports its own typed `ContextModule` (types, `LinqR` `Queryable` schemas, canonical `system.*` nodes, monikers, policy defaults). `s2-spec::catalog::Catalog` composes them and statically enforces:
   - **Zero path collisions**
   - **Zero moniker collisions** across `{first-level strip-system. heads}` ∪ `{10 nested monikers}` ∪ `{verbs}` ∪ `{scopes}`
   - **Zero plural shorthands** (`services`, `processes`, `devices`, `sockets`, `batteries`, `thermals`, `conditions`, `packages`, `updates` are ALL retired — use `<resource>.inventory` or unkeyed table leaves like `thermal.readings`)
   - **Zero `volume` root moniker** (use `storage.volume` / `storage.volume.inventory` so it never collides mentally with `playback.volume`)
   - **One remote scope:** `fleet/` only (`lan/` retired completely)
   - **One policy key per node:** its canonical `system.*` path (`system.telemetry.*` retired completely)

4. **Strict `One` vs. `Inventory` Separation + Fast-Fail 1-Turn Hints:**
   - `s2 service` is strictly the host summary (`One`); `s2 service.inventory` is strictly the keyed list (`Inventory`).
   - Never silently rewrite removed spellings or guess `.inventory`. Instead, maintain a tiny **error-only hint table** (consulted strictly *after* canonical + moniker resolution fails) that tells humans and small LLMs the exact canonical form in one turn (e.g., `unknown resource 'services' — use 'service.inventory' (or 'service' for summary)`).

5. **Security & Purity Uncompromised:**
   - `#![forbid(unsafe_code)]` in `s2-spec`, `s2-media`, `s2-engine`, `s2-fleet`, `s2-web`, `s2-cli`, and `s2-adapter-linux`.
   - Zero `Permit::unrestricted()` anywhere in `crates/`.
   - All 5 LinqR `#[rules]` formal proofs (`verify_rules.rs`) and zero-leak tracing guarantees preserved.
   - Zero SQLite, OpenSSL, `aws-lc`, or CMake dependencies in default CLI/engine builds; zero Git dependencies (`linqr = "0.3.0"`, `koi-wire = "2.2.0"` from crates.io).

---

## 2. Wave & Gate Map

| Wave | Work Packages | Goal | Coordinator Gate |
| --- | --- | --- | --- |
| **Wave 1** | `WP-R1.1`, `WP-R1.2`, `WP-R1.3` | Extract `crates/s2-media`; build 10 `s2-spec::context::*` modules + `Catalog`; split `PlatformAdapter` into per-context adapter traits | **Gate-R1** |
| **Wave 2** | `WP-R2.1`, `WP-R2.2`, `WP-R2.3` | Demolish monolithic `namespaces.rs` (12k LOC) across Windows, Linux, and FreeBSD adapters into vertical bounded-context modules | **Gate-R2** |
| **Wave 3** | `WP-R3.1`, `WP-R3.2`, `WP-R3.3` | Collapse 3 engine eras (`query_exec`, `namespace_exec`, `resources`, `CanonicalDomain`, `TIER0_MONIKERS`, `lan/`) into 1 clean `Catalog`-driven engine + parser + watch/fleet/history | **Gate-R3** |
| **Wave 4** | `WP-R4.1`, `WP-R4.2`, `WP-R4.3` | Unify `s2-fleet`, `s2-web`, `MCP`, and `s2-cli` onto pure v2 canonical contract + shape-driven renderer | **Gate-R4** |
| **Wave 5** | `WP-R5.1`, `WP-R5.2` | Add `architecture_boundaries.rs`, clean-slate canonical policy, full docs rewrite, 3-OS release verification (`v0.3.0`) | **Gate-R5** |

---

## 3. Worker Autonomy & Guardrails (Low-Bureaucracy Protocol)

To keep execution fast without sacrificing safety:
- **Authorized without asking:** Any adjacent edits inside `E:\repo\github\sylin-org\s2` clearly required to keep the workspace green — updating imports, re-exports, test fixtures, `Cargo.toml` workspace members, `Cargo.lock` (only for workspace member changes, never adding unrequested external crates), and docs touched by the active wave. Document any adjacent files in the ledger handoff.
- **Hard stops (MUST pause and ask Coordinator):**
  1. Touching any sibling repo (`LinqR`, `koi`) or adding any new external crate dependency not already in workspace `Cargo.toml`.
  2. Weakening any security boundary (trust rings, `Permit`/`Guard`/`Veil`, redaction, `#![forbid(unsafe_code)]`, local-only privacy defaults on `clipboard`, `display.capture`, `console`, `audio.recording`).
  3. Making `git commit`, `git tag`, `git push`, or publishing releases.
  4. Advancing past a Wave Gate before the Coordinator marks that Gate `DONE`.
- **Every Wave must leave the workspace 100% green:** zero failing tests, zero Clippy warnings across Windows, `x86_64-unknown-linux-musl`, and `x86_64-unknown-freebsd`, and exact verification counts logged in [LEDGER.md](LEDGER.md).
