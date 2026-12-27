# Worker Prompt — Wave 2 (`triad-hygiene-hardening`)

Copy and paste the prompt below to start a worker agent on **Wave 2** (`WP-H2.1` → `WP-H2.2`), stopping at **Gate-H2**.

---

```text
You are an implementation worker on Wave 2 (Final Wave) of the Triad Hygiene, CI Hardening & Architecture Review epic (`triad-hygiene-hardening`).

## Read First
1. `E:\repo\github\sylin-org\s2\docs\epics\triad-hygiene-hardening\README.md`
2. `E:\repo\github\sylin-org\s2\docs\epics\triad-hygiene-hardening\WORK_PACKAGES.md` (Wave 2 section)
3. `E:\repo\github\sylin-org\s2\docs\epics\triad-hygiene-hardening\LEDGER.md` (`Gate-H1` is `DONE`; Wave 2 is `READY`)

## Your Assignment — Wave 2 Only (Cross-Triad Architecture, Dead-Code & Distribution Hygiene + Full 3-Repo Verification)

1. `WP-H2.1` — Architecture & Code Hygiene Audit (`s2`, `koi`, `LinqR`):
   - **Dead-code & `#[allow]` audit:** Inspect `#[allow(dead_code)]`, `#[allow(unused)]`, and `#[allow(clippy::...)]` across `s2/crates/` and `koi/crates/`. Remove genuinely dead helpers/code; keep only clearly justified platform-gated or architectural allows (with concise 1-line rationale if non-obvious). Do not touch public APIs or weaken any security/proof test.
   - **Oversized module hygiene in `s2`:**
     - Split `crates/s2-media/src/display.rs` (3,201 LOC) cleanly into cohesive internal submodules under `crates/s2-media/src/display/` (e.g., PNG codec/deflate, resize/color physics & ladder, capture hub/session, tests) preserving exact public exports and `#![forbid(unsafe_code)]`.
     - Inspect `crates/s2-engine/src/linq_parser/` for any leftover oversized file or redundant glue and tidy cleanly if warranted (without changing grammar or public signatures).
   - **Packaging & version/doc hygiene across `koi` and `s2`:**
     - In `koi`: verify `python -B packaging/release.py check v2.2.0` (or equivalent dry check) and `node --test packaging/npm/test/launcher.test.js` pass, and audit `koi` public docs (`README.md`, `CHANGELOG.md`, `docs/*.md`) for any stale `2.0.0`/`2.1.0` version references where `2.2.0` is expected.
     - In `s2`: audit public docs (`README.md`, `VISION.md`, `CONTINUATION.md`, `CONTRIBUTING.md`, `SECURITY.md`, `docs/*.md`, `docs/namespaces/*.md`, `docs/adapters/*.md`) for any stale `0.2.0`/`0.3.0`/`LinqR 0.3.0` references and verify all relative Markdown links resolve (0 broken links).
   - **Record a concise Architecture & Hygiene Findings Report** in `LEDGER.md` (both issues fixed in Wave 2 and larger deferred candidates like `LinqR` relaxing `=0.3.x` exact pins for `0.4.0`, `s2-adapter-macos`, and publishing `s2-spec`/`s2-adapter-*` to crates.io).

2. `WP-H2.2` — Full 3-Repo Parallel Verification:
   Run and report exact counts across all three repositories (DEFAULT parallel threads everywhere — NO `RUST_TEST_THREADS=1`!):
   - **`LinqR` (`E:\repo\github\sylin-org\LinqR`):**
     - `cargo tree -p linqr -e normal` (sole direct dep: `linqr-macros 0.3.1`)
     - `python -B scripts/check-release.py`
     - `cargo test --workspace --locked`
     - `cargo test --workspace --doc --locked`
     - All 5 standalone examples (`cargo check --locked --all-targets` + `cargo clippy --locked --all-targets -- -D warnings`, plus `tickets --all-features`)
     - `cargo clippy --workspace --all-targets --locked -- -D warnings`
   - **`Koi` (`E:\repo\github\sylin-org\koi`):**
     - `cargo fmt --check`
     - `cargo test --locked -p koi-wire --no-default-features`
     - `cargo test --locked -p koi-wire --all-features`
     - `cargo test --locked -p koi-daemon --test architecture_boundaries --test verify_grants --test contract_conformance --test cli_intent`
     - `cargo test --workspace --locked`
     - `cargo clippy --workspace --all-targets --locked -- -D warnings`
     - `node --test packaging/npm/test/launcher.test.js`
   - **`S²` (`E:\repo\github\sylin-org\s2`):**
     - `cargo test --workspace --locked` (DEFAULT parallel threads!)
     - `cargo test -p s2-media --locked`
     - `cargo test -p s2-engine --no-default-features --locked`
     - `cargo test -p s2-engine --features history --locked history`
     - `cargo test -p s2-engine --test architecture_boundaries --locked`
     - `cargo test -p s2-engine --test verify_rules --locked`
     - `cargo test -p s2-cli --features history --locked`
     - 4/4 strict Clippy (workspace Windows, minimal engine, `x86_64-unknown-linux-musl`, `x86_64-unknown-freebsd`)
     - `.\scripts\build-release.ps1 -Check` confirming strictly **3** x86_64 binaries + `SHA256SUMS.txt` verified!

## Autonomy & Guardrails
- You have leeway for safe hygiene refactors, dead-code removal, internal module splits, and doc/version fixes across `LinqR`, `koi`, and `s2`. Log all edits in `LEDGER.md`.
- HARD STOPS:
  - Do NOT break any public API, wire contract, CLI grammar, `#![forbid(unsafe_code)]`, `Permit`/`Guard`/`Veil`, `architecture_boundaries`, `verify_rules`, or `verify_grants` invariant.
  - Do NOT add new external crate dependencies or alter `core/linqr`'s sole dependency (`linqr-macros`).
  - Do NOT delete `s2/.build/freebsd-sysroot` or `s2/.build/freebsd-15.1-RELEASE-base.txz`.
  - Do NOT run `git commit`, `git tag`, `git push`, `gh pr create`, or `cargo publish`. Stop cleanly at **Gate-H2**.

Update `E:\repo\github\sylin-org\s2\docs\epics\triad-hygiene-hardening\LEDGER.md` marking `WP-H2.1`..`WP-H2.2` as `NEEDS_REVIEW` and `Gate-H2` as `READY`, fill in the `Final (Gate-H2)` column and findings table, append your session handoff, and report back cleanly for final Coordinator review.
```
