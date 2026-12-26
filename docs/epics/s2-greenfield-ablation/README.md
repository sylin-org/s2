# S² Greenfield Ablation & LinqR Sync — Operating Manual

This epic runs two tightly coupled tracks toward a clean greenfield `S²` release:
1. **LinqR Update Sync:** Ensure every S² capability, schema, watch stream, wire encoder, and suitability rule delegates cleanly to `LinqR v0.2.0` (`147a5e4`) with zero stale shims or duplicate machinery.
2. **Aggressive Technical-Debt Ablation:** Delete duplicated MCP protocol code, dead pre-ablation `/api/this/*` & `/api/exec` references, redundant parser pre-processing, manual wire serialization branches, and dead helpers—and decouple `Cargo.toml` from requiring a manual sibling `../LinqR` checkout so S² builds standalone in CI and for external contributors.

---

## 1. Canonical Files & Repo Rules

| Role | Path |
| :--- | :--- |
| **Target repository** | `e:\repo\github\sylin-org\s2` (`LinqR` is read-only unless Coordinator escalates) |
| **Live State Ledger (read first)** | `docs/epics/s2-greenfield-ablation/LEDGER.md` |
| **Work Package Specs** | `docs/epics/s2-greenfield-ablation/WORK_PACKAGES.md` |
| **Copy-Paste Prompts** | `docs/epics/s2-greenfield-ablation/WORKER_PROMPT.md` |
| **Baseline Reference** | `main` @ `651a9ba` (`LinqR` `dev` @ `147a5e4`) |

---

## 2. Greenfield Ablation Discipline (Mandatory for All Workers)

1. **Measure Every Deletion:** Every `GA-*` package must record exact **before/after physical line counts** for every modified/deleted file in `LEDGER.md`. Ablation means *net simplification*—never replace 100 lines of old glue with 200 lines of new abstraction.
2. **Zero Compatibility Cruft for Dead v0 Routes:** `/api/this/*` and `/api/exec` were already ablated in favor of `/api/v1/s2`. Remove every leftover reference from schemas, examples, and helpers.
3. **Preserve Documented v1 Contracts:** Keep `/api/v1/s2`, `/api/v1/policy`, `/api/v1/tile/{target}`, `/api/v1/{koi,codec,proto}`, `/mcp`, CLI verbs, Shell-Native LINQ grammar, and JSON v1 response envelopes intact.
4. **Zero `Permit::unrestricted()` Anywhere in `crates/`:** Including `s2-spec`, `s2-engine`, `s2-web`, and `s2-cli`.
5. **All Core S² Invariants Hold:**
   - `#![forbid(unsafe_code)]` everywhere outside isolated Win32 FFI in `s2-adapter-windows`.
   - 0% idle load (no background polling/watchers on startup; clean teardown on last unsubscribe).
   - `S2Response` uses `#[serde(tag = "kind")]` — never add a flattened payload field named `"kind"`.
   - Always run workspace tests serially on Windows: `cargo test --workspace -- --test-threads=1` (AMD AMF parallel driver safety).
   - Zero `innerHTML`, zero external CDN links, zero PII/LAN IPs/secrets in git.
   - Cross-OS parity: `.\scripts\build-release.ps1 -Check` (Windows, Linux musl, FreeBSD) must pass at every Gate.
   - **Do NOT edit `../LinqR`:** If an ablation exposes a genuine LinqR limitation, log it as `A-01`+ in `LEDGER.md` under **Ablation Friction Notes** and pause or keep S² clean.

---

## 3. Worker Execution Loop

1. Read `LEDGER.md` → confirm your assigned `GA-*` WP is `READY` (or `CHANGES_REQUESTED`). Never start a `BLOCKED` WP.
2. Claim it immediately in `LEDGER.md` (`READY` → `IN_PROGRESS`, with `<provider>/<model>` and date).
3. Record baseline line counts (`before`) of target files.
4. Read ONLY your WP section in `WORK_PACKAGES.md` and its `Read First` files.
5. Implement strictly inside `Allowed to Edit / Create`, respecting `Do NOT Touch`.
6. Run every Verification Command until 100% green with zero warnings (`-D warnings`).
7. Update `LEDGER.md`: transition `IN_PROGRESS` → `NEEDS_REVIEW` (never `DONE`), record exact before/after LOC delta and test counts, append a Session Handoff Log entry, and stop at the active Gate.
