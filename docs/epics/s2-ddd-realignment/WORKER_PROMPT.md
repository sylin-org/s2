# Worker Prompt — Wave 5 (`s2-ddd-realignment`)

Copy and paste the prompt below to start a worker agent on **Wave 5** (`WP-R5.1` → `WP-R5.2`), stopping at **Gate-R5**.

---

```text
You are an implementation worker on the S² Greenfield DDD Realignment epic (`s2-ddd-realignment`) in `E:\repo\github\sylin-org\s2`.

## Read First
1. `E:\repo\github\sylin-org\s2\docs\epics\s2-ddd-realignment\README.md`
2. `E:\repo\github\sylin-org\s2\docs\epics\s2-ddd-realignment\WORK_PACKAGES.md` (Wave 5 section)
3. `E:\repo\github\sylin-org\s2\docs\epics\s2-ddd-realignment\LEDGER.md` (`Gate-R4` is `DONE`; Wave 5 is `READY`)

## Your Assignment — Wave 5 Only (Architectural Proofs, Documentation Rewrite & `v0.3.0` Release Readiness)
Lock in the greenfield DDD architecture with permanent boundary tests, refresh all public documentation so zero stale v1/plural/`lan/`/`volume` references remain, bump workspace version to `0.3.0`, and run full 3-OS release verification:

1. `WP-R5.1` — Architecture Boundary Tests, Clean-Slate Policy & Security Audit:
   - Add **`crates/s2-engine/tests/architecture_boundaries.rs`** enforcing permanently:
     - **Bounded-context completeness:** every node across all 10 `Catalog::MODULES` has a valid `system.*` path, shape, canonical policy key, `describe` output, and fixture/provider path.
     - **Grammar purity:** zero collisions across first-level heads, strictly the 10 allowed nested monikers (`hostname`, `card`, `doctor`, `cpu`, `gpu`, `memory`, `socket`, `playback`, `recording`, `battery`), verbs, and scopes; `volume` and plural shorthands (`services`, `processes`, `devices`, `sockets`, `batteries`, `thermals`, `conditions`, `packages`, `updates`) are rejected with actionable 1-turn hints; `lan/` is rejected with a `fleet/` hint.
     - **Zero-ghost source scan:** scan `crates/` confirming zero `CanonicalDomain`, zero `TIER0_MONIKERS`, zero `system.telemetry.`, zero `Permit::unrestricted()`, zero adapter `namespaces.rs` files, zero `s2-engine/src/{query_exec,namespace_exec,resources,resource_models}.rs`, zero `s2-spec/src/{domains,namespace,manifest,schema}.rs`, and zero `s2-cli/src/render/{domains,namespaces}.rs`.
     - **Crate safety & purity:** `#![forbid(unsafe_code)]` present on `s2-spec`, `s2-media`, `s2-engine`, `s2-fleet`, `s2-web`, `s2-cli`, and `s2-adapter-linux`.
     - **Dependency purity:** verify default CLI/engine dependency trees contain zero SQLite (`rusqlite`/`libsqlite3-sys`), OpenSSL, `aws-lc`, or CMake; `--no-default-features` engine contains zero `s2-media` and zero `linqr-fs`.
   - Verify all 5 formal `linqr/verify` proofs in `verify_rules.rs` and zero-leak `linqr-tracing` tests pass.

2. `WP-R5.2` — Full Public Documentation Rewrite & `0.3.0` Release Readiness:
   - Refresh all public documentation to match the greenfield DDD architecture, 10 bounded contexts, `crates/s2-media` crate, pure v2 canonical contract, and zero-overlap grammar (zero plural commands like `s2 batteries`/`s2 services`/`s2 thermals`/`s2 packages`/`s2 updates`, zero `lan/`, zero `volume` root moniker, zero v1/v2 dual-protocol caveats):
     - `README.md`, `VISION.md`, `CONTINUATION.md`, `CONTRIBUTING.md`, `SECURITY.md`
     - `docs/QUICKSTART.md`, `docs/HOWTO.md`, `docs/CODEC.md`
     - `docs/namespaces/STANDARD.md`, `docs/namespaces/MANIFEST.md` (verified 1:1 against `Catalog`!), `docs/namespaces/USAGE.md`
     - Archive or cleanly update `docs/namespaces/README.md` (remove obsolete pre-realignment v1-vs-v2 migration prose or mark clearly as historical record; keep historical `docs/epics/*` untouched)
     - `docs/adapters/{README,windows,linux,freebsd,ADAPTER_PLAYBOOK}.md`
   - Keep documentation prose crisp, human, and direct (no AI filler).
   - Bump `[workspace.package] version` in root `Cargo.toml` to `"0.3.0"` and refresh `Cargo.lock` for the version bump (keep `linqr* = "0.3.0"` and `koi-wire = "2.2.0"` strictly from crates.io — zero Git deps).
   - Verify **every relative Markdown link** across public docs resolves cleanly (0 broken links).

## Autonomy & Guardrails
- You have leeway to make obviously safe adjacent edits inside `E:\repo\github\sylin-org\s2` (updating docs, test assertions referencing version `0.3.0`, `Cargo.lock` for the workspace bump) without stopping to ask. Record adjacent edits in the ledger handoff.
- HARD STOPS:
  - Do NOT touch sibling repos (`LinqR`, `koi`) or add new external crate dependencies.
  - Do NOT weaken `#![forbid(unsafe_code)]`, trust rings, `Permit`/`Guard`/`Veil`, redaction, or privacy defaults.
  - Do NOT run `git commit`, `git tag`, `git push`, or publish GitHub releases. Stop cleanly at **Gate-R5**.

## Required Verification Before Stopping at Gate-R5
Run all of these (use `RUST_TEST_THREADS=1` for full workspace test runs) and report exact counts:
- `cargo test -p s2-engine --test architecture_boundaries --locked`
- `cargo test --workspace --locked`
- `cargo test -p s2-cli --features history --locked`
- `cargo test -p s2-engine --no-default-features --locked`
- `cargo test -p s2-engine --features history --locked history`
- `cargo test -p s2-engine --test verify_rules --locked`
- `cargo clippy --workspace --all-targets --locked -- -D warnings`
- `cargo clippy -p s2-engine --no-default-features --all-targets --locked -- -D warnings`
- `cargo clippy -p s2-cli --target x86_64-unknown-linux-musl --locked -- -D warnings`
- `cargo clippy -p s2-cli --target x86_64-unknown-freebsd --locked -- -D warnings`
- `.\scripts\build-release.ps1 -Check` (Windows x64, Linux x86_64 musl, FreeBSD x86_64 + SHA256SUMS verification)
- Relative Markdown link check across public docs (report exact count resolved / 0 broken)
- Stale-command scan across public docs (`README.md`, `VISION.md`, `CONTINUATION.md`, `CONTRIBUTING.md`, `SECURITY.md`, `docs/*.md`, `docs/namespaces/*.md`, `docs/adapters/*.md`) confirming 0 stale `lan/`, `system.telemetry.`, `s2 services`, `s2 batteries`, `s2 thermals`, `s2 processes`, `s2 devices`, `s2 packages`, `s2 updates` examples.

Update `docs/epics/s2-ddd-realignment/LEDGER.md` marking `WP-R5.1`..`WP-R5.2` as `NEEDS_REVIEW` and `Gate-R5` as `READY`, fill in the `Final (v0.3.0)` column in the LOC scorecard, append your session handoff, and report back cleanly for final Coordinator review.
```
