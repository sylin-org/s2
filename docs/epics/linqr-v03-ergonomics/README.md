# LinqR `v0.3` Dogfooding Ergonomics & S² Adoption — Operating Manual

This cross-repo epic upstreams all eight real-world ergonomics gaps discovered while building and ablating **S²:Prelude `v0.1.0`** (`F-05`, `F-06`, `F-09`, `F-10`, `F-11`, `F-12`, `A-01`, `A-02`) into **LinqR**'s adapter crates — and then immediately dogfoods every new capability inside **S²** to delete the temporary local workarounds.

The epic is structured so smaller or lower-cost coding models from any provider can execute self-contained Work Packages with strict file boundaries, while a high-reasoning **Coordinator** audits API purity, enforces architectural invariants, and unlocks each Gate.

---

## 1. Canonical Files & Repo Roles

| Role | Path |
| :--- | :--- |
| **Upstream repository (Wave 1 + `WP-V3.7`)** | `e:\repo\github\sylin-org\LinqR` (branch `dev`, baseline `147a5e4`) |
| **Downstream dogfood repo (Wave 2)** | `e:\repo\github\sylin-org\s2` (branch `main`, baseline `84864a7` / `v0.1.0`) |
| **Live State Ledger (read first)** | `e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\LEDGER.md` |
| **Work Package Specs** | `e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\WORK_PACKAGES.md` |
| **Copy-Paste Worker Prompts** | `e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\WORKER_PROMPT.md` |
| **Git-ignored LinqR local pointer** | `e:\repo\github\sylin-org\LinqR\.tmp\ACTIVE_EPIC.md` |

> **Why does the ledger live in `s2/docs/epics/`?**
> `LinqR/docs/` is strictly public documentation (checked by `linqr-doc-tests` and wiki builds). Keeping internal multi-agent execution ledgers alongside S²'s previous epic kits (`s2-linqr-modernization/` and `s2-greenfield-ablation/`) keeps `LinqR`'s git history spotless while `LinqR/.tmp/ACTIVE_EPIC.md` lets any agent started in `LinqR` find the ledger immediately.

---

## 2. Non-Negotiable Invariants (Coordinator Rejects Violations)

### A. `LinqR` Invariants (Wave 1 + `WP-V3.7`)
1. **Zero `core/linqr` or `storage/linqr-store` Bloat:** Every Wave 1 package targets an adapter crate (`linqr-codec`, `linqr-wire`, `linqr-tracing`, `linqr-stream`, `linqr-fs`, `linqr-sqlite`). Do **not** edit `core/linqr`, `core/linqr-macros`, or `storage/linqr-store` without explicit Coordinator authorization.
2. **Core Dependency Tree Must Stay Pure:** `cargo tree -p linqr -e normal` must remain `linqr` → `linqr-macros` only (byte-for-byte identical to baseline `147a5e4`).
3. **Zero S² Leakage Upstream:** Every new API, doc comment, error message, and test in `LinqR` must be 100% domain-agnostic (tickets, metrics, sensors, files, jobs — never S² domain terms like `TrustRing`, `MachineCard`, `s2`, `S2Engine`, or `CanonicalDomain`).
4. **Zero New `unsafe` Code:** Keep `#![forbid(unsafe_code)]` across all touched adapter crates (`linqr-sqlite`'s existing isolated `Session` `unsafe impl Send` must not expand).
5. **Backward Compatibility for `v0.2` Callers:** Existing `WireFormat::write`, `Permit::answers`, `KeyedView`, `TracingMonitor`, `Entries::signals`, and `Sqlite::open` / `create_table` defaults must preserve exact existing behavior. All new behaviors are additive or opt-in.
6. **Zero Clocks in `linqr-stream`:** Follow ADR 0059 strictly — `Feed::sustained` uses explicit `TimedInput<T>` UTC `Timestamp`s and monotonic ticks, never `Instant::now()` or `SystemTime::now()`.
7. **Zero-Leak Observability:** `linqr-tracing` must never log row payloads, bound parameter values, or (in error-kind-only mode) raw error message strings.
8. **Strict Warnings & Docs:** Every modified crate passes `cargo test`, `cargo test --doc`, and `cargo clippy --all-targets -- -D warnings` with zero warnings.

### B. `S²` Invariants (Wave 2: `WP-V3.8`..`WP-V3.10`)
1. **Net Glue Deletion:** Record exact before/after physical line counts in `LEDGER.md` for every touched file. The whole point of Wave 2 is deleting S² workarounds now owned by `LinqR`.
2. **Local Sibling Testing Without Dirtying `Cargo.toml`:** During Wave 2 (and Wave 1's unmodified `S²` canary), copy `e:\repo\github\sylin-org\s2\.cargo\config.toml.example` to `.cargo/config.toml` (git-ignored) so `S²` compiles against your local `../LinqR` working tree. **Do NOT edit `S²`'s `Cargo.toml` Git pin during `WP-V3.8`..`V3.10`** — the Coordinator bumps the Git pin and restores/updates `Cargo.lock` atomically at `Gate-2` after `LinqR` is committed and pushed!
3. **All S² Security & Runtime Invariants Hold:**
   - Zero `Permit::unrestricted()` anywhere in `crates/`.
   - `#![forbid(unsafe_code)]` outside `s2-adapter-windows` FFI.
   - 0% idle load (no background threads/polling/watchers on startup; clean teardown on last unsubscribe).
   - Zero SQLite packages in default `s2-cli` / `s2-engine` normal dependency trees (`history` stays opt-in).
   - Always run S² workspace tests serially on Windows: `cargo test --workspace -- --test-threads=1`.
   - Zero PII, LAN IPs, hostnames, or secrets in git.

---

## 3. Worker Execution Loop

1. Read `LEDGER.md` → verify your target `WP-V3.*` is `READY` (or `CHANGES_REQUESTED`). Never start a `BLOCKED` WP unless explicitly authorized for sequential local execution.
2. Claim it immediately in `LEDGER.md` (`READY` → `IN_PROGRESS`, with `<provider>/<model>` and date).
3. Read **only** your WP section in `WORK_PACKAGES.md` and its `Read First` files.
4. Implement strictly inside `Allowed to Edit / Create` and respect `Do NOT Touch`. If you hit an unexpected boundary blocker, log it under **Epic Friction Notes** in `LEDGER.md` and pause for Coordinator authorization instead of crossing the boundary silently.
5. Run every Verification Command in your WP until 100% green with zero warnings.
6. Update `LEDGER.md`: transition `IN_PROGRESS` → `NEEDS_REVIEW` (never `DONE`), record exact test counts (and before/after physical LOC for Wave 2), append a compact **Session Handoff Log** entry, and stop at the active Gate.
