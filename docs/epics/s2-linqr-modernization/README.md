# S² ↔ LinqR Modernization Epic — Operating Manual

This directory is the **provider-agnostic execution kit** for modernizing **S²** onto **LinqR `v0.2.0`** while dogfooding general-purpose operator primitives back upstream into **LinqR**.

Any coding agent (from any model or provider) working in **either** `s2` or `LinqR` should be able to pick up, execute one bounded Work Package (`WP-*`), verify it mechanically, and hand off cleanly without prior chat history.

---

## 1. Repository Layout & Canonical Files

| Role | Path |
| :--- | :--- |
| **S² repository** | `e:\repo\github\sylin-org\s2` |
| **LinqR repository** | `e:\repo\github\sylin-org\LinqR` |
| **Live State Ledger (read first)** | `docs/epics/s2-linqr-modernization/LEDGER.md` |
| **Work Package Specs** | `docs/epics/s2-linqr-modernization/WORK_PACKAGES.md` |
| **Copy-Paste Prompts** | `docs/epics/s2-linqr-modernization/WORKER_PROMPT.md` |
| **LinqR local pointer (git-ignored)** | `..\LinqR\.tmp\ACTIVE_EPIC.md` |

S² already depends on the sibling LinqR checkout via relative path dependencies in `e:\repo\github\sylin-org\s2\Cargo.toml` (`../LinqR/core/linqr`, `../LinqR/adapters/linqr-{wire,stream,codec}`).

---

## 2. The Dogfooding Boundary (Scope of Concern)

Every agent must respect which repository owns what:

| Belongs in **LinqR** | Belongs in **S²** |
| :--- | :--- |
| Domain-agnostic query, wire, codec, permit, stream, storage, or verification primitives that *any* Rust application (ticketing, CI, finance, IoT) would reuse. | OS/hardware/fleet domain semantics (processes, VRAM, sockets, systemd/SCM/rc.d, `TrustRing`, Koi meshes, media pipelines, CLI/Web/MCP UX, hardware honesty). |
| Strictly inside `adapters/` (`linqr-codec`, `linqr-wire`, etc.) unless the Coordinator approves a `core/` change. | Consumes LinqR primitives instead of re-implementing generic parsing, caching, routing, or merge machinery locally. |

**Escalation Rule:** If an S² worker encounters a missing general primitive or ergonomic gap in LinqR, **do not** hack around it with large S² glue and **do not** silently edit `../LinqR`. Record the concrete friction in `LEDGER.md` under **Friction & Upstream Queue** and finish or pause cleanly so the Coordinator can schedule/adjust the LinqR WP.

---

## 3. Non-Negotiable Invariants (Both Repos)

### S² Invariants (see `s2/AGENTS.md` and `s2/CONTINUATION.md`)
1. **`#![forbid(unsafe_code)]`** in every crate except isolated Win32 FFI seams in `s2-adapter-windows`.
2. **0% Idle Load:** No background polling loops, file watchers, or telemetry threads spawned on startup unless explicitly activated by a subscriber or opt-in flag; tear down completely when the last subscriber drops.
3. **Single-Flow Web API:** `/api/v1/s2` is the unified execution surface. Never add duplicate bespoke REST endpoints for capabilities that flow through `S2Engine::execute`.
4. **Serde `"kind"` Tag Trap:** `S2Response` uses `#[serde(tag = "kind")]`. Never give any flattened payload struct a serialized field named `"kind"` (rename it, e.g., `#[serde(rename = "node_kind")]`).
5. **Strictest-Ring Privacy:** Keep `system.display.{capture,preview,virtual}`, `system.console`, `system.audio.devices.recording`, `system.file.read`, and `system.clipboard` at `Local`/`Off` defaults. Never allow lower rings to infer veiled/denied fields via `where` predicates or logs.
6. **Windows Parallel Test Safety:** Always run workspace tests serially (`cargo test --workspace -- --test-threads=1`) to avoid AMD AMF (`amfrt64.dll`) driver crashes when two live Media Foundation H.264 tests run concurrently.
7. **Zero `innerHTML`, Zero CDN, Zero PII:** All UI DOM work in `crates/s2-web/ui/` uses safe DOM constructors. Never commit IPs, usernames, tokens, SSH keys, or host-specific data.
8. **Cross-OS Compilation:** Changes in `s2-spec` / `s2-engine` must keep `s2-adapter-linux` and `s2-adapter-freebsd` compiling cleanly (`.\scripts\build-release.ps1 -Check` on Windows). Never compile on remote `test-*` / `stone-*` hosts.

### LinqR Invariants (see `LinqR/AGENTS.md`)
1. **Zero Unsafe:** `[workspace.lints.rust] unsafe_code = "forbid"` applies everywhere.
2. **Dependency Firewall:** `core/linqr` depends ONLY on `linqr-macros` (plus optional type bridges). `storage/linqr-store` depends ONLY on `linqr` (+ optional `linqr-store-macros`). No `serde`, `serde_json`, async runtimes, or C libraries in `core/` or `storage/`. Check with `cargo tree -p linqr -e normal`.
3. **Core Speaks Only LinqR:** No engine terms, no S² concepts, no storage names in `core/`.
4. **Sealed Mandatory Scopes:** `Scoped` and `Restricted` row scopes remain private and prepended ahead of stage 0.
5. **Public API Steadiness:** Keep existing `docs/QUICKSHEET.md` APIs backward-compatible; prefer additive opt-in builders/modules. Update affected tests and docs alongside code.
6. **Disposable Files:** Put any temporary logs or scratch outputs strictly inside git-ignored `target/` or `.tmp/`, and remove them when done.

---

## 4. Worker Execution Protocol (Cold-Start Loop)

Follow these 6 steps in order. Do not skip step 2 or step 6.

1. **Inspect `LEDGER.md`:** Check **Current Frontier** and the **Master Ledger Table**. Pick either the WP ID assigned by the user or the highest-priority `READY` WP for your repository (`S²` or `LinqR`). Never start a `BLOCKED` WP.
2. **Claim the WP in `LEDGER.md`:** Change its status from `READY` → `IN_PROGRESS`, and fill `Owner / Model` with `<provider>/<model>` and UTC/local date.
3. **Read Targeted Context Only:** Open `WORK_PACKAGES.md` and read your WP's full specification. Read **only** the files listed under `Read First` (plus symbols they directly reference) to stay fast and within budget.
4. **Implement Within Guardrails:** Edit only files listed under `Allowed to Edit / Create`. Respect `Do NOT Touch` strictly. Add every test listed under `Required Tests`.
5. **Verify Mechanically:** Run every command listed under `Verification Commands` for your WP until all pass with zero warnings (`-D warnings`).
6. **Hand Off & Stop:**
   - Update `LEDGER.md`: set status `IN_PROGRESS` → `NEEDS_REVIEW`, fill `Verification` with exact pass counts, append any LinqR/S² friction to **Friction & Upstream Queue**, and append a concise entry to **Session Handoff Log**.
   - **Never mark your own WP `DONE`.** Only the Coordinator transitions `NEEDS_REVIEW` → `DONE` (or `CHANGES_REQUESTED`) and unblocks downstream WPs.
   - Return the short structured summary from `WORKER_PROMPT.md` to the user.

---

## 5. Coordinator Gate Protocol

When one or more WPs reach `NEEDS_REVIEW`, the Coordinator (typically a higher-reasoning model) runs the Gate review:

1. Inspect `git diff` / `git status` against the WP's `Allowed to Edit / Create` and `Do NOT Touch` boundaries.
2. Check the **5 Binary Criteria**:
   - **Scope fidelity:** No unrequested refactors or side edits.
   - **Dogfooding cleanliness:** Zero OS/S² leakage into `LinqR`; zero re-invented LinqR mechanics in `S²`.
   - **Security & privacy integrity:** No `Permit::unrestricted()` leaks, no filter-oracle bypasses on denied/veiled fields, no tracing payload leaks, no weakened auth/Host checks.
   - **Repo invariants:** Zero unsafe, zero idle threads, no `"kind"` serde collisions, `cargo tree` clean in LinqR.
   - **Mechanical verification:** Independently run workspace tests, strict Clippy (`-D warnings`), and for S² gates `.\scripts\build-release.ps1 -Check` (and for Wave 3/4, LinqR's `cargo test --workspace` + S² canary).
3. Update `LEDGER.md`:
   - If passing: mark WP `DONE` (or if issues exist, mark `CHANGES_REQUESTED` with exact bullet fixes).
   - Once all WPs feeding a Gate are `DONE`, mark `Gate-N` `DONE`, record the Gate audit entry, and flip newly unblocked downstream WPs from `BLOCKED` → `READY` + update **Current Frontier**.
