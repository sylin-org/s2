# Copy-Paste Worker Dispatch Prompts

Use one of the prompts below to launch an external coding agent (any provider/model) on **Wave 1** (`LinqR` adapter ergonomics) or **Wave 2** (`LinqR` docs + `S²` adoption).

---

## Prompt 1 — Single-Agent Full Wave 1 (`LinqR`: `WP-V3.1` → `WP-V3.6`, Stop at `Gate-1`)

> Best when delegating the entire upstream `LinqR` wave to one capable external agent.

```text
You are an implementation worker on the "LinqR v0.3 Dogfooding Ergonomics & S² Adoption" cross-repo epic.

Workspace paths:
- Target implementation repo: E:\repo\github\sylin-org\LinqR (branch `dev`, baseline `147a5e4`)
- Canonical epic ledger (read/update here only in S²): e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\LEDGER.md

Before writing any code, read:
1. e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\README.md
2. e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\LEDGER.md
3. Wave 1 sections (WP-V3.1 through WP-V3.6) of e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\WORK_PACKAGES.md

Your assignment:
Execute Wave 1 sequentially inside E:\repo\github\sylin-org\LinqR in this exact order:
  1. WP-V3.1 (linqr-codec — A-01 opt-in bare-row wire framing)
  2. WP-V3.2 (linqr-wire + linqr-tracing — F-06 observable PreparedAnswer + error-kind-only tracing, F-09 typed permitted join branch)
  3. WP-V3.3 (linqr-stream — F-10 bounded per-key sustained condition operator with explicit time)
  4. WP-V3.4 (linqr-fs — F-11 single-file invalidations surviving atomic replace-by-rename)
  5. WP-V3.5 (linqr-sqlite — F-12 managed bounded append-only history/time-series table)
  6. WP-V3.6 (linqr-wire + linqr-stream — F-05 ordered complete keyed selections + A-02 host-supplied identity keys)

Strict rules:
- For each WP: claim it in LEDGER.md (READY -> IN_PROGRESS with your model name & date), read its `Read First` files, edit ONLY its `Allowed to Edit / Create` files, run ALL its verification commands until 100% green with 0 warnings, transition it to `NEEDS_REVIEW` (never `DONE`), and append a compact Session Handoff Log entry.
- You are authorized to proceed from WP-V3.1 through WP-V3.6 sequentially on this single session (unlocking WP-V3.6 locally once WP-V3.2 and WP-V3.3 are NEEDS_REVIEW).
- Do NOT touch `core/linqr/`, `core/linqr-macros/`, `storage/linqr-store/`, or `adapters/linqr-sqlite/src/driver/session.rs`. If you hit a genuine seam that requires touching any file outside a WP's allowlist, log it under Epic Friction Notes in LEDGER.md and STOP to request Coordinator authorization.
- Zero S² terminology anywhere in LinqR (use generic domain examples like tickets, metrics, files, sensors).
- Zero new `unsafe` code; zero clocks (`Instant::now` / `SystemTime::now`) in `linqr-stream`.
- Preserve 100% backward compatibility for existing v0.2 LinqR callers and tests.
- Do NOT modify any S² source file (only `LEDGER.md`).
- After WP-V3.6 passes, run a final Wave 1 verification in LinqR:
  1. `cargo test -p linqr-codec -p linqr-wire -p linqr-tracing -p linqr-stream -p linqr-fs -p linqr-sqlite`
  2. `cargo test -p linqr-codec -p linqr-wire -p linqr-tracing -p linqr-stream -p linqr-fs -p linqr-sqlite --doc`
  3. `cargo clippy --workspace --all-targets -- -D warnings`
  4. `cargo tree -p linqr -e normal` (confirm strictly `linqr` -> `linqr-macros` only)
  5. Unmodified S² compatibility canary: temporarily copy `e:\repo\github\sylin-org\s2\.cargo\config.toml.example` to `.cargo/config.toml`, run `cargo test --manifest-path e:\repo\github\sylin-org\s2\Cargo.toml -p s2-engine -- --test-threads=1`, then remove `.cargo/config.toml` and run `git -C e:\repo\github\sylin-org\s2 checkout -- Cargo.lock` so S²'s working tree has ZERO changes except `LEDGER.md`.
- STOP at `Gate-1` for Coordinator API & purity audit. Do NOT start Wave 2 (`WP-V3.7`..`WP-V3.10`) and do NOT commit or push git branches.

End with a concise report summarizing each WP, exact test counts, `cargo tree -p linqr -e normal` status, S² canary result, and any logged friction.
```

---

## Prompt 2 — Parallel Single-WP Worker (Wave 1A: Pick ONE of `WP-V3.1`..`WP-V3.5`)

> Best when fanning out Wave 1A across multiple cheaper models simultaneously (all 5 touch disjoint crates).

```text
You are an implementation worker assigned ONLY to <WP-ID> on the "LinqR v0.3 Dogfooding Ergonomics & S² Adoption" epic.

Read:
1. e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\README.md
2. e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\LEDGER.md
3. ONLY the `<WP-ID>` section of e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\WORK_PACKAGES.md

Execution protocol:
1. Verify `<WP-ID>` is `READY` (or `CHANGES_REQUESTED`) in LEDGER.md and claim it (`IN_PROGRESS`).
2. Implement strictly inside E:\repo\github\sylin-org\LinqR within `<WP-ID>`'s `Allowed to Edit / Create` files.
3. Respect all LinqR invariants: zero edits to `core/` or `storage/`, zero S² terminology, zero new `unsafe`, 100% backward compatibility.
4. Run every Verification Command in `<WP-ID>` until 100% green with zero warnings (`-D warnings`).
5. Update LEDGER.md (`IN_PROGRESS` -> `NEEDS_REVIEW`, append Session Handoff Log entry) and STOP. Do not start any other WP and do not commit.
```

---

## Prompt 3 — Wave 2 Dispatch Template (Use ONLY After Coordinator Passes `Gate-1`)

```text
Gate-1 has PASSED in e:\repo\github\sylin-org\s2\docs\epics\linqr-v03-ergonomics\LEDGER.md.
You are assigned to execute Wave 2:
- WP-V3.7 in E:\repo\github\sylin-org\LinqR (docs, checked examples & ADR 0060)
- WP-V3.8, WP-V3.9, WP-V3.10 in e:\repo\github\sylin-org\s2 (adopt all 8 new LinqR v0.3 APIs and delete S² workarounds)

Before starting:
1. Read README.md, LEDGER.md, and Wave 2 in WORK_PACKAGES.md.
2. In e:\repo\github\sylin-org\s2, copy `.cargo/config.toml.example` to `.cargo/config.toml` (git-ignored) so S² compiles against local `../LinqR`. Do NOT edit `Cargo.toml` Git pins — Coordinator bumps them at Gate-2.
3. Record exact before/after physical line counts for every modified S² file in LEDGER.md.
4. Run all Wave 2 verification commands (including S² serial workspace tests `--test-threads=1`, `--no-default-features`, `--features history`, `verify_rules`, strict Clippy `-D warnings`, and zero SQLite in default `s2-cli`).
5. Mark WP-V3.7..WP-V3.10 `NEEDS_REVIEW` in LEDGER.md and STOP at `Gate-2` for Coordinator audit & pin sync. Do not commit or push.
```
