# Work Packages: Triad Hygiene, CI Hardening & Architecture Review

Read [README.md](README.md) and [LEDGER.md](LEDGER.md) before starting. Execute packages sequentially within the authorized wave and stop at the Coordinator Gate.

---

# Wave 1 — Live CI Fixes, Parallel Test Isolation & Workspace Cleanup

## `WP-H1.1` — `LinqR` Standalone Example Lockfile Sync & Drift Guard (`E:\repo\github\sylin-org\LinqR`)

- **Root Cause:** `LinqR` CI (`52043645698`) failed because all 5 standalone example manifests (`examples/{tickets,eligibility,review_queue,artifact_watch,disk_monitor}/Cargo.lock`) remained pinned to `0.3.0` after the `0.3.1` workspace bump, causing `cargo check --locked` / `cargo clippy --locked` to fail.
- **Deliverables:**
  1. Refresh `Cargo.lock` in all 5 standalone examples (`tickets`, `eligibility`, `review_queue`, `artifact_watch`, `disk_monitor`) to resolve cleanly against `0.3.1` (matching CI's exact commands).
  2. Verify every standalone example passes CI's exact commands:
     - `cargo check --locked --manifest-path examples/<name>/Cargo.toml --all-targets` (with `RUSTFLAGS=-Dwarnings`)
     - `cargo clippy --locked --manifest-path examples/<name>/Cargo.toml --all-targets -- -D warnings`
     - `cargo check --locked --manifest-path examples/tickets/Cargo.toml --all-targets --all-features`
     - `cargo clippy --locked --manifest-path examples/tickets/Cargo.toml --all-targets --all-features -- -D warnings`
  3. Add a concise, cross-platform release-hygiene check script (e.g., `scripts/check-release.py` or extending existing scripts — check `LinqR/scripts/` first!) that verifies workspace version parity across root `Cargo.toml`, `Cargo.lock`, `CHANGELOG.md`, and all 5 `examples/*/Cargo.lock` files so this drift can never ship again.
  4. Run `cargo test -p linqr -p linqr-stream --locked` and `cargo clippy --workspace --all-targets --locked -- -D warnings`.

## `WP-H1.2` — `S²` Parallel Test Isolation & Zero `$HOME` Leakage (`E:\repo\github\sylin-org\s2`)

- **Root Cause 1 (Live `v0.4.0` CI Failure):** `s2-engine`'s `tests::slice1_power_session_substrate_and_wol_end_to_end` panicked on GitHub Actions with `run power.wake node-zero --dry-run: NotFound { domain: "wol_cache", id: "node-zero" }` because `S2Engine::new` loads `WolCache::load_default()` (`~/.s2/wol-cache.json`), leaking global home-dir state across tests (only passing locally when serial test execution happened to leave `node-zero` behind).
- **Root Cause 2 (Windows Parallel Audio Flake):** `s2-adapter-windows`'s `live_wasapi_loopback_tap_opens_and_stops_cleanly` contends with concurrent live COM/audio tests under parallel test threads and enforces a tight 500ms teardown budget on Bluetooth headsets.
- **Deliverables:**
  1. **Audit EVERY test in `crates/`** (`rg "default_wol_cache_path|home_dir|USERPROFILE|HOME|\.s2|S2_WOL_CACHE|S2_POLICY|env::set_var" crates/`) for:
     - Global `~/.s2/*` reads/writes during tests
     - Process-wide `std::env::set_var` races across parallel test threads
     - Shared fixed temp file names in `std::env::temp_dir()` without unique per-test PID/atomic-counter suffixes
  2. **Fix `WolCache` & Engine Test Isolation:**
     - Add an explicit in-memory / isolated constructor (e.g., `WolCache::in_memory()` and `S2Engine::with_wol_cache(...)` or `S2Engine::for_test(...)` / `#[cfg(test)]` default isolation) so fixture engines NEVER read or write `~/.s2/wol-cache.json` or `~/.s2/policy.json`.
     - Ensure `slice1_power_session_substrate_and_wol_end_to_end` explicitly seeds its own isolated `WolCache` with `node-zero` (and verify `architecture_boundaries::fixture_describes_and_dispatches_every_resource` also runs cleanly with zero pre-existing `~/.s2/wol-cache.json`!).
  3. **Fix Windows Live Audio/Hardware Test Contention:**
     - Serialize live WASAPI / audio capture tests in `s2-adapter-windows` behind a test-only `Mutex<()>` (poison-safe) and make teardown assertions honest for Bluetooth/shared-mode endpoints while still verifying timely clean thread exit (no hung threads).
     - Fix any other parallel test flake discovered when running **`cargo test --workspace --locked` WITHOUT `RUST_TEST_THREADS=1`** (run it **3 consecutive times** in default parallel mode and confirm **0 failures**!).
  4. Audit `s2/.github/workflows/ci.yml` to verify CI runs cleanly under default parallel test execution.

## `WP-H1.3` — Safe Workspace Clutter & Release Artifact Cleanup (`s2` & `koi`)

- **Deliverables:**
  1. Inspect `E:\repo\github\sylin-org\s2\.build\`:
     - **KEEP** `freebsd-sysroot/` and `freebsd-15.1-RELEASE-base.txz` (verify `scripts/build-release.ps1` still finds the FreeBSD sysroot cleanly!).
     - Remove all stale one-off logs, scripts, and snapshot directories (`gapsnap`, `transsnap`, `lq`, `*.log`, `*.py`, `*.ps1`, `*-deploy`, `*-fixture`, `freebsd-15.0-RELEASE-base.txz`, etc.) so `.build/` is lean and clean.
  2. Remove stale `E:\repo\github\sylin-org\s2\dist\s2-linux-i686-musl` (and old `SHA256SUMS.txt` entries if stale) so `.\scripts\build-release.ps1 -Check` produces a clean **3-asset** `SHA256SUMS.txt` (`s2-windows-x86_64.exe`, `s2-linux-x86_64-musl`, `s2-freebsd-x86_64`).
  3. Inspect `E:\repo\github\sylin-org\koi\local\` — report its size and whether it is gitignored/untracked; remove only confirmed stale one-off backup snapshots (`local/dev-alignment-20261224/`) if untracked and clearly superseded by `v2.2.0` (never delete tracked files or user secrets/keys!).

### **Gate-H1 Verification**
- `LinqR`: all 5 standalone examples pass `cargo check --locked` + `cargo clippy --locked -- -D warnings` (plus `tickets --all-features`); `cargo clippy --workspace --all-targets --locked -- -D warnings` passes; `cargo tree -p linqr -e normal` = `linqr-macros` only.
- `S²`: `cargo test --workspace --locked` (DEFAULT parallel threads, **NO `RUST_TEST_THREADS=1`**) passes **3 consecutive times** with 0 failures! Plus minimal engine, `architecture_boundaries` (9/9), `verify_rules` (5/5), `s2-cli --features history`, 4/4 strict Clippy, and `.\scripts\build-release.ps1 -Check` verifying strictly 3 fresh x86_64 binaries.
- Update [LEDGER.md](LEDGER.md) (`WP-H1.1`..`WP-H1.3` → `NEEDS_REVIEW`, `Gate-H1` → `READY`) and stop.

---

# Wave 2 — Cross-Triad Architecture, Dead-Code & Distribution Hygiene Review

## `WP-H2.1` — Architecture & Code Hygiene Audit (`s2`, `koi`, `LinqR`)

- **Goal:** Perform a disciplined, evidence-based hygiene sweep across all three repositories without inventing new features or breaking any public contract.
- **Deliverables:**
  1. **Dead-code & unused-helper check:** Run strict Clippy + inspect any `#[allow(dead_code)]` / `#[allow(unused)]` attributes across `s2/crates/` and `koi/crates/` — remove genuinely dead code and justify any intentionally retained platform-gated allows.
  2. **Oversized file hygiene in `s2`:** Inspect `crates/s2-media/src/display.rs` (3,201 LOC) and `crates/s2-engine/src/linq_parser/` (check largest modules) — if clean, natural internal splits improve clarity without changing public exports (e.g., splitting PNG codec vs. capture hub vs. compression ladder in `s2-media/src/display/`), perform those clean splits.
  3. **Packaging & version hygiene across `koi` and `s2`:**
     - Verify `koi/packaging/release.py check v2.2.0` and `koi/packaging/npm` tests (`node --test test/launcher.test.js`) pass cleanly, and audit `koi` docs (`README.md`, `CHANGELOG.md`, `docs/`) for any stale `2.0.0` or `2.1.0` version references where `2.2.0` is expected.
     - Audit `s2` docs (`README.md`, `VISION.md`, `CONTINUATION.md`, `CONTRIBUTING.md`, `docs/*.md`, `docs/namespaces/*.md`, `docs/adapters/*.md`) for any stale `0.2.0` / `0.3.0` / `LinqR 0.3.0` references and verify all relative Markdown links resolve (0 broken).
  4. **Write a crisp Architecture Hygiene Findings Summary** in [LEDGER.md](LEDGER.md) listing:
     - Issues found & fixed directly in this pass
     - Any larger structural candidates deferred for a dedicated future epic (e.g., `LinqR` relaxing `=0.3.x` exact pins in `0.4.0`, `s2-adapter-macos`, publishing `s2-spec`/`s2-adapter-*` to `crates.io`).

## `WP-H2.2` — Full 3-Repo Final Parallel Verification

- **Deliverables:**
  - **`LinqR`:** `cargo tree -p linqr -e normal` (1 dep: `linqr-macros`), workspace tests + doctests + all 5 standalone examples (`--locked` + Clippy) + workspace strict Clippy (0 warnings).
  - **`Koi`:** `cargo fmt --check`, `koi-wire --no-default-features`, `koi-wire --all-features`, `architecture_boundaries` (5/5), `verify_grants` (5/5), `contract_conformance` (2/2), `cli_intent` (2/2), `cargo test --workspace --locked`, strict Clippy (0 warnings), `node --test packaging/npm/test/launcher.test.js` (6/6).
  - **`S²`:** `cargo test --workspace --locked` (DEFAULT parallel threads, 0 failures), `s2-media`, `s2-engine --no-default-features`, `architecture_boundaries` (9/9), `verify_rules` (5/5), `s2-cli --features history`, 4/4 strict Clippy (workspace Windows, minimal engine, `x86_64-unknown-linux-musl`, `x86_64-unknown-freebsd`), and `.\scripts\build-release.ps1 -Check` (strictly 3 x86_64 binaries + `SHA256SUMS.txt`).

### **Gate-H2** — Final Coordinator Sign-Off
Update [LEDGER.md](LEDGER.md) (`WP-H2.1`..`WP-H2.2` → `NEEDS_REVIEW`, `Gate-H2` → `READY`). Do **NOT** commit, tag, push, or publish — stop for Coordinator audit and commit/PR/push sequencing.
