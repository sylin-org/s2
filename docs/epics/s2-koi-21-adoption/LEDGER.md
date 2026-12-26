# S² — Koi `2.1` Adoption & Legacy Viewer Ablation — Live Execution Ledger

> **Single Source of Truth** for `E:\repo\github\sylin-org\s2` (`main` @ `ce2dc56`), targeting `koi-wire @ df9d75fb` (sharing `LinqR @ 63866c2`).
> Read `README.md` for invariants and `WORK_PACKAGES.md` for work package specs.

---

## Current Frontier (Quick Start for Incoming Agents)

- **Epic COMPLETE:** All 2 waves (`WP-S1`–`WP-S4`, **4/4 WPs**) and both Coordinator gates (`Gate-S1`–`Gate-S2`, **2/2 Gates**) have **PASSED**.
- **Summary:** Retired `/v1/protected-routes` viewers & `curl` subprocess transport (−1,391 tracked LOC, −20.0%), adopted `koi-wire @ df9d75fb` (default `client` only, zero C deps, single `LinqR @ 63866c2`, MSRV `1.92`), canonical `KOI_URL`/`KOI_DISABLED`/`KOI_TOKEN_FILE` contract, pure-Rust `KOI/2` member IPC & lifecycle streams, and refreshed all public docs. Ready for user commit/push sign-off.

---

## Status State Machine

`BLOCKED` → `READY` → `IN_PROGRESS` → `NEEDS_REVIEW` → `DONE` (or `CHANGES_REQUESTED`)

---

## Master Work Package & Gate Ledger

| ID | Wave | Tier | Status | Depends On | Owner / Model | Summary / Verification |
| :--- | :---: | :---: | :---: | :--- | :--- | :--- |
| `WP-S1` | W1 | Mid | `DONE` | — | OpenAI/GPT-6 2026-12-26 | Audited at Gate-S1: deleted `viewer.rs`, `protected.rs`, `protected/tests.rs`, `protected_fixture.rs`, `test-koi-viewers.ps1`, `serve-protected`, and `curl`/temp-PEM layer (`0` remnants in `crates/`). |
| `WP-S2` | W1 | Mid | `DONE` | `WP-S1` | OpenAI/GPT-6 2026-12-26 | Audited at Gate-S1: pinned `koi-wire @ df9d75fb` (default `client` only, zero C deps, single `LinqR @ 63866c2`), MSRV `1.92`, canonical `KOI_URL`/`KOI_DISABLED`/`KOI_TOKEN_FILE` (`O_NOFOLLOW`/reparse-safe, loopback-only), `koi-wire` DTOs, `mesh_peers("s2")`, batched readiness. |
| `WP-S3` | W1 | Mid | `DONE` | `WP-S2` | OpenAI/GPT-6 2026-12-26 | Audited at Gate-S1: adopted `koi_wire::member` (`dial_member`/`dial_with`/`connect_on`/`accept_on`/`MemberListener::bind_with`) & `KoiClient::watch_lifecycle`, preserving Windows SID check, broker fallback, and Unix `.lock` recovery. |
| `Gate-S1` | W1 | High | `DONE` | `WP-S1`..`S3` | Antigravity 2026-12-26 | Independent audit PASSED: −1,391 tracked LOC (−20.0%), 0 retired remnants, single `LinqR @ 63866c2`, 0 `aws-lc`/`openssl` deps, workspace 659/659 (1 ignored), minimal engine 114/114, history 9/9, rule proofs 5/5, 3-OS strict Clippy 0 warnings. Wave 2 unlocked. |
| `WP-S4` | W2 | Small | `DONE` | `Gate-S1` | OpenAI/GPT-6 2026-12-26 | Audited at Gate-S2: refreshed `README.md`, `docs/{QUICKSTART,HOWTO,CODEC}.md`, `SECURITY.md`, and platform guides for `KOI_*` contract, pure-Rust `KOI/2`, and Rust `1.92` MSRV (0 stale public refs, 306/306 links, 0 `.rs`/Cargo edits). |
| `Gate-S2` | W2 | High | `DONE` | `WP-S4` | Antigravity 2026-12-26 | Final audit PASSED: 0 stale public doc refs, clean `koi`/`LinqR`, strict Clippy 0 warnings, `s2-cli` 44/44, `s2-fleet` 40/40, `s2-web` 54/54 (full 659-test suite & 3-OS builds verified at Gate-S1 with 0 Rust changes since). Ready to commit & push. |

---

## Baseline LOC Scorecard (Measured 2026-12-26 at `ce2dc56`)

After counts include tests in the seven tracked files. The reduction is 1,391 lines (20.0%).

| File | Baseline LOC | After LOC | Delta |
|---|---:|---:|---:|
| `crates/s2-fleet/src/viewer.rs` | 811 | 0 | -811 |
| `crates/s2-web/src/protected.rs` | 254 | 0 | -254 |
| `crates/s2-fleet/src/koi.rs` | 2,431 | 2,526 | +95 |
| `crates/s2-fleet/src/lib.rs` | 2,356 | 1,955 | -401 |
| `crates/s2-fleet/src/member.rs` | 344 | 371 | +27 |
| `crates/s2-web/src/member.rs` | 461 | 447 | -14 |
| `crates/s2-cli/src/koi_lifecycle.rs` | 314 | 281 | -33 |
| **Tracked Total** | **6,971** | **5,580** | **-1,391** |

---

## Epic Friction Notes

Workers: log genuine architectural, security, 3-OS cross-compile, or upstream `koi`/`LinqR` boundary blockers here.

| ID | Found In | Target | Summary | Disposition |
| :--- | :--- | :--- | :--- | :--- |
| *(none yet)* | — | — | — | — |

---

## Coordinator Evaluation Log

| Date | Gate / WP | Reviewer / Model | Verdict | Findings / Action Items |
| :--- | :--- | :--- | :--- | :--- |
| 2026-12-26 | Epic Setup | Antigravity (Coordinator) | `INITIALIZED` | Bootstrapped S² Koi `2.1` Adoption & Legacy Viewer Ablation epic after pushing Koi `2.1` to `origin/dev` at `df9d75fb` (sharing `LinqR @ 63866c2`). Unlocked Wave 1 (`WP-S1` → `WP-S2` → `WP-S3`). |
| 2026-12-26 | `Gate-S1` (`WP-S1`..`S3`) | Antigravity (Coordinator) | `PASSED` | Audited `s2-fleet/src/{koi.rs,member.rs}`, `s2-web/src/member.rs`, `s2-cli/src/koi_lifecycle.rs`, `Cargo.toml`, and `Cargo.lock`. Verified 0 remnants of `protected-routes`/`S2_KOI_VIEWER`/`serve-protected`/`curl.exe`/`CachedWebRoot`; 0 local `.cargo/config.toml` overrides; single `LinqR @ 63866c2`; 0 `aws-lc`/`openssl` deps; `koi` and `LinqR` untouched; −1,391 tracked LOC (−20.0%). Independently passed locked workspace (659/659, 1 ignored), minimal engine (114/114), history (9/9), rule proofs (5/5), and strict Clippy across Windows, Linux musl, and FreeBSD (0 warnings). Marked `WP-S1`..`S3` and `Gate-S1` `DONE`; unlocked Wave 2 (`WP-S4` → `READY`). |
| 2026-12-26 | `Gate-S2` (`WP-S4` / Final) | Antigravity (Coordinator) | `PASSED` | Audited `README.md` and `docs/{QUICKSTART,HOWTO,CODEC}.md` diffs: verified 0 stale public references to `serve-protected`/`S2_KOI_VIEWER`/`protected-routes`/`1.91`, canonical `KOI_URL`/`KOI_DISABLED`/`KOI_TOKEN_FILE` + Rust `1.92` documented cleanly, and zero `.rs`/Cargo changes since Gate-S1. Independently re-verified strict workspace Clippy (0 warnings) and `s2-cli` (44/44) + `s2-fleet` (40/40) + `s2-web` (54/54); `koi` and `LinqR` spotless. Marked `WP-S4` and `Gate-S2` `DONE` — epic complete and ready for user commit/push sign-off. |

---

## Session Handoff Log (Append-Only)

### 2026-12-26 — Epic Bootstrap — Antigravity (Coordinator)
- **Status transition:** Initialized (`WP-S1`..`WP-S3` set to `READY`; `Gate-S1` and Wave 2 blocked pending Wave 1).
- **Files touched:** `docs/epics/s2-koi-21-adoption/{README.md,WORK_PACKAGES.md,LEDGER.md}`.
- **Notes:** Confirmed Koi `df9d75fb` shares `LinqR @ 63866c2` and keeps default `koi-wire` (`client`) 100% pure Rust (zero C/CMake/`aws-lc-sys` deps), preserving S²'s Windows + Linux musl + FreeBSD 3-OS pipeline.
- **Suggested next WP:** `WP-S1` → `WP-S2` → `WP-S3`, stopping at `Gate-S1`.

### 2026-12-26 — WP-S1 — OpenAI/GPT-6
- **Status** `NEEDS_REVIEW`. Tracked LOC 5,451 (-1,520 from baseline).
- Removed the viewer, protected listener, CLI, fixture and curl/temporary CA transport. Updated the console hint. Kept bounded card discovery and moved shared validators to member IPC.
- Fleet 34, web 54 and CLI 44 tests passed. Strict workspace Clippy passed with zero warnings. No retired references under crates.

### 2026-12-26 — WP-S2 — OpenAI/GPT-6
- **Status** `NEEDS_REVIEW`. Tracked LOC 5,510 (-1,461 from baseline).
- Pinned `koi-wire @ df9d75fb` and Rust 1.92. Added the optional patch example, Unix no-follow open flags via libc, disabled member lookup when Koi is off and updated mock wire responses. Tokens are read privately for literal loopback only. Peer inventory and readiness batches use 404-only legacy fallbacks.
- Fleet 38/38, minimal engine 114/114 and strict workspace Clippy passed. CLI normal tree and three normal/build target trees use only client/default, no C toolchain, aws-lc-sys, openssl-sys or SQLite dependencies. Ten distinct LinqR packages share `63866c2`. No Koi in spec or minimal engine.

### 2026-12-26 — WP-S3 — OpenAI/GPT-6
- **Status** `NEEDS_REVIEW`. Tracked LOC 5,580 (-1,391 from baseline).
- Adopted SDK member dialing and acceptance, preserved the SID-checked Windows opener, restricted broker fallback and Unix socket lock. Enforced one discovery snapshot and rejected ambient substitutes for stale members. The lifecycle worker uses the SDK stream with idle timeout, backoff, instance replay, withdrawal and 404 heartbeat fallback.
- Locked workspace 659 passed, 0 failed, 1 ignored. Ran that live SYSTEM pipe identity test separately, 1/1 passed. Minimal engine 114/114, history 9/9, rule proofs 5/5. Strict Clippy and `build-release.ps1 -Check` passed on Windows, Linux musl and FreeBSD with zero warnings. Verified all three x86_64 release checksums.
- Docker Linux fleet 40/40 and web 54/54 passed with networking off. Windows release served locally with each disable flag and zero mock-daemon contacts. Linux release served with Koi offline. No live multi-host exercise or FreeBSD runtime test.
- **Gate-S1** is `READY`. No new friction, upstream edits, local Cargo override, deployment, commit or push. Wave 2 remains blocked.

### 2026-12-26 — WP-S4 — OpenAI/GPT-6
- **Status** `NEEDS_REVIEW`. Refreshed the guides, security and platform notes for Rust 1.92, the Koi 2.1 environment and pure-Rust `KOI/2` member calls. Preserved dated test results and removed obsolete setup steps.
- All 100 relative links in `README.md` and `docs/*.md` resolved. The wider public check covered 306 links across 28 files, with zero broken links or retired references. Historical work packages and audit logs retain their original terminology.
- Locked workspace tests passed 659 with 0 failures. The one ignored live SYSTEM pipe test passed separately. Locked strict Clippy and `build-release.ps1 -Check` passed with zero warnings. Verified all three x86_64 release checksums (Windows, Linux musl, FreeBSD).
- All 189 Rust and Cargo file hashes match the start of WP-S4. No new friction or upstream edits. Stopped at `Gate-S2` (`READY`) without committing or pushing.
