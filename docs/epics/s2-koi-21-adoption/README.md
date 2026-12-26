# S² — Koi `2.1` (`koi-wire`) Adoption & Legacy Viewer Ablation Epic

> **Target Repo:** `E:\repo\github\sylin-org\s2` (branch `main`, baseline `ce2dc56`)
> **Pinned Upstream Dependencies:**
> - `LinqR @ 63866c2` (`https://github.com/sylin-org/LinqR`) — already pinned, **do NOT modify `E:\repo\github\sylin-org\LinqR`**
> - `koi-wire @ df9d75fb` (`https://github.com/sylin-org/koi`) — **do NOT modify `E:\repo\github\sylin-org\koi`**

## Objective

Adopt Koi `2.1`'s `koi-wire` companion SDK and canonical `KOI_*` environment contract across `s2-fleet`, `s2-web`, and `s2-cli`, while aggressively ablating two major layers of technical debt:
1. **Dead `/v1/protected-routes` viewer & `curl` subprocess plumbing (~1,500+ LOC):** Koi retired `/v1/protected-routes` in favor of automatic `KOI/2` Certmesh member routes (`aa6dea3b`). S² still carries `viewer.rs` (811 LOC), `protected.rs` (254 LOC), `serve-protected` CLI wiring, and an entire `curl`/`curl.exe` temp-PEM subprocess layer in `KoiVerifiedTransport` that only existed for retired viewers.
2. **Hand-rolled Koi protocol plumbing (~1,000+ LOC):** Hand-rolled Koi DTOs and 5-endpoint peer joins in `s2-fleet/src/koi.rs`, hand-rolled `KOI/2` framing & Windows accept pools in `s2-fleet/src/member.rs` + `s2-web/src/member.rs`, and a hand-rolled raw-TCP HTTP/1.0 SSE parser in `s2-cli/src/koi_lifecycle.rs`.

## Non-Negotiable Invariants

1. **Zero C/CMake dependencies in S² default builds:** Pin `koi-wire` with its default `client` feature ONLY (do **NOT** enable `koi-wire/jwt` or `koi-wire/tls` in S²). This preserves pure-Rust 3-OS cross-compilation (`Windows`, `x86_64-unknown-linux-musl`, `x86_64-unknown-freebsd`) with zero `aws-lc-sys` / C compiler requirements.
2. **Exact shared `LinqR` revision:** Both S² and `koi-wire @ df9d75fb` pin `LinqR @ 63866c2`. Confirm `Cargo.lock` contains only one `linqr-wire` / `linqr` version (zero duplicate LinqR crates).
3. **`STACK-0001` D3 ("works alone, lights up together"):** S² must continue to start, serve, and run fleet mDNS discovery cleanly when Koi is absent, offline, or disabled via `KOI_DISABLED=1` or `S2_NO_KOI=1`.
4. **Zero security regressions:**
   - Verified Koi peers MUST NEVER silently downgrade to ambient HTTP.
   - `s2-web/src/member.rs` MUST keep `TrustRing::Mesh` ingress classification, strict `Host`/`Origin`/forwarding-header checks, and Unix stale-socket `.lock` recovery.
   - Windows `s2-fleet/src/member.rs` and `s2-web/src/member.rs` MUST keep `s2_adapter_windows::koi_pipe::open` Win32 SID verification (via `koi_wire::member::{dial_with, MemberListener::bind_with}`) and S²'s Windows standard-user `127.0.0.1:7722` broker fallback for read-only metrics/card/suggestions.
   - `KOI_TOKEN_FILE` bearer tokens may ONLY be sent to the configured local Koi API URL, never logged and never forwarded to remote peers.
5. **No upstream repo edits:** Do not edit `E:\repo\github\sylin-org\koi` or `E:\repo\github\sylin-org\LinqR`.
6. **Clean lockfile & Git pins:** Keep `Cargo.toml` pinned to Git `rev = "df9d75fb"` (and `LinqR` at `63866c2`) with no uncommitted `.cargo/config.toml` local override.

## Worker Autonomy & Sensible Leeway

- You do **not** need to pause for obviously safe adjacent housekeeping (e.g., wiring `mod.rs`/`lib.rs`/`Cargo.toml`/`Cargo.lock`, updating affected unit/integration tests, cleaning unused imports, updating `.cargo/config.toml.example`). Make the clean fix and note it briefly in the `LEDGER.md` handoff.
- Pause and log a friction item in `LEDGER.md` ONLY for genuine architectural, security, 3-OS cross-compile, or upstream `koi`/`LinqR` boundary blockers.
- Execute sequentially, update `LEDGER.md` after each work package, and **stop at each Coordinator Gate** (`Gate-S1`, `Gate-S2`). Never commit or push.
