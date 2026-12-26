# S² `0.2` — Intent-First Operator Surface, Cross-Layer Explain & Unattended Parity

> **Target Repo:** `E:\repo\github\sylin-org\s2` (branch `main`, baseline `3f9d608`)
> **Isolation Rule:** Do **NOT** modify `E:\repo\github\sylin-org\LinqR` or `E:\repo\github\sylin-org\koi`.

## Objective

Make S² feel effortless for humans and rock-solid to leave running unattended across Windows, Linux, and FreeBSD:
1. **Intent-first CLI:** Bare `s2` gives an instant, calm machine summary; `s2 help` speaks plain operator intent instead of internal engine jargon; human short nouns (`batteries`, `thermals`, `conditions`, `packages`, `updates`, `diagnostics`, `suggestions`) work seamlessly at top level without forcing `.inventory` dot-paths.
2. **Cross-layer `s2 explain` + `http_client.rs` ablation:** Fuse Koi's `/v1/explain/{target}` (when Koi is reachable, 100% D3 optional) with local OS service/socket/process/condition evidence into one causal chain—and replace/shrink the 1,115-line hand-rolled `s2-fleet/src/http_client.rs` onto `hyper` (already in `s2-fleet`).
3. **Unattended parity:** Add `s2 install` / `uninstall` (Windows Scheduled Task, Linux `systemd`, FreeBSD `rc.d`), bounded rotating redacted logs + `s2 logs`, and clean `s2 history` inspection backed by `linqr-sqlite` (opt-in `history` feature, keeping default `s2-cli` / `s2-engine` 100% SQLite-free and zero-C-dep!).

## Non-Negotiable Invariants

1. **Zero C/CMake/SQLite deps in default S² builds:** Default `s2-cli` and `s2-engine` MUST remain 100% pure Rust (zero `aws-lc-sys`, `openssl-sys`, `rusqlite` in default tree) so Windows + `x86_64-unknown-linux-musl` + `x86_64-unknown-freebsd` cross-builds stay green!
2. **`STACK-0001` D3 ("works alone, lights up together"):** `s2 explain`, `s2 install`, and `s2 serve` MUST work cleanly when Koi is offline or `KOI_DISABLED=1`.
3. **MCP & wire compatibility:** Keep all canonical `system.*` namespace paths, TrustRing/CapabilityPolicy rules, and `verify_rules` formal proofs 100% intact.
4. **Zero `unsafe` in engine/fleet/web/cli** and zero warnings under strict 3-OS Clippy (`Windows`, `x86_64-unknown-linux-musl`, `x86_64-unknown-freebsd`).
5. **No commits or pushes:** Stop at `Gate-S2-1` for Coordinator audit.

## Sensible Leeway

Handle safe adjacent housekeeping (module/Cargo/test/UI/doc updates) without pausing and note it in `LEDGER.md`. Pause ONLY for genuine architectural, security, 3-OS cross-compile, or upstream boundary blockers.
