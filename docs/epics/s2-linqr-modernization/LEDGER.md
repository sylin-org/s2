# S² ↔ LinqR Modernization — Live Execution Ledger

> **Single Source of Truth** for all workers and coordinators across `e:\repo\github\sylin-org\s2` and `e:\repo\github\sylin-org\LinqR`.
> Read `README.md` for rules, `WORK_PACKAGES.md` for task specs, and `WORKER_PROMPT.md` for dispatch prompts.

---

## Current Frontier (Quick Start for Incoming Agents)

- **Epic Status:** `COMPLETE` (16/16 Work Packages `DONE`, 5/5 Coordinator Gates `PASSED`)
- **Ready Now:** None — ready for git commit/review across `S²` and `LinqR`.
- **LinqR `v0.3` Follow-Up Backlog:** `F-05`, `F-06`, `F-09`, `F-10`, `F-11`, `F-12` (see Friction Queue below).

---

## Status State Machine

- `BLOCKED` — Upstream dependency or Coordinator Gate not yet `DONE`. Do not start.
- `READY` — Unblocked and available to claim.
- `IN_PROGRESS` — Claimed by an active worker (include `Owner / Model` + date).
- `NEEDS_REVIEW` — Worker finished implementation and verification; awaiting Coordinator review.
- `CHANGES_REQUESTED` — Coordinator found concrete issues (see **Coordinator Evaluation Log**); ready for any worker to fix.
- `DONE` — Coordinator verified diff, invariants, and tests.

---

## Master Work Package & Gate Ledger

| ID | Repo | Wave | Lane | Tier | Status | Depends On | Owner / Model | Commit / Ref | Verification Summary |
| :--- | :---: | :---: | :---: | :---: | :---: | :--- | :--- | :--- | :--- |
| `WP-0.1` | `S²` | W0 | A | Small | `DONE` | — | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-0. `lib.rs` 9,126 -> 730; 124/124 `s2-engine` tests + `F-04`/`F-05` audited. |
| `WP-0.2` | `S²` | W0 | B | Small | `DONE` | — | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-0. `lib.rs` 9,264 -> 406; 48/48 `s2-web` tests audited. |
| `Gate-0` | `Coord` | W0 | — | High | `DONE` | `WP-0.1`, `WP-0.2` | Antigravity (2026-12-25) | Working tree | Full workspace tests (`--test-threads=1`), strict Clippy `-D warnings` (Windows/Linux/FreeBSD), LinqR clean. |
| `WP-1.1` | `S²` | W1 | A | Mid | `DONE` | `Gate-0` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-1: zero `Permit::unrestricted()`, `RingGuard` veils/denies across queries, watches & typed resources (`caller_permit_applies_to_typed_gpu_inventory`). |
| `WP-1.2` | `S²` | W1 | A | Small | `DONE` | `WP-1.1` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-1: `describe_domain` delegates to `permitted_domain`, HTTP & stdio MCP caller-scoped (`lan_mcp_discovery_*`, `lan_mcp_structured_exec_*`). |
| `WP-1.3` | `S²` | W1 | B | Mid | `DONE` | `Gate-0` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-1 interim audit: `QueryPage` (no `"kind"` collision), `group_by`/`aggregate`/`per_group`/`page`/`cursor`, `WireFormat::write`, 4/4 tests + full suite green. |
| `WP-1.4` | `S²` | W1 | C | Small | `DONE` | `Gate-0` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-1 interim audit: `TracingMonitor` + canonical-label completion spans, zero payload/error leak, sentinel regression green (`F-06` logged). |
| `Gate-1` | `Coord` | W1 | — | High | `DONE` | `WP-1.1`..`WP-1.4` | Antigravity (2026-12-25) | Working tree | Independent security/MCP/tracing audit + 629 workspace tests (`--test-threads=1`) + strict Clippy + spotless `LinqR` tree. Wave 2 unlocked. |
| `WP-2.1` | `S²` | W2 | A | Mid | `DONE` | `Gate-1` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-2: shared `Router<T>` + `route_cdc`, per-subscriber permits, silent veiled edits, 0% idle teardown (250 ms bounded wait), lag recovery. |
| `WP-2.2` | `S²` | W2 | B | Mid | `DONE` | `Gate-1` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-2: `Feed::window` + `TimedInput` deterministic replay (zero sleeps), sustained metric conditions, bounded 5,000-entry state (`F-10`). |
| `WP-2.3` | `S²` | W2 | C | Small | `DONE` | `Gate-1` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-2: `linqr-fs` image notifications with fallback + opt-in `S2_POLICY_HOT_RELOAD=1` (1 MiB cap, strict JSON, malformed-edit retention, `F-11`). |
| `WP-2.4` | `S²` | W2 | D | Small | `DONE` | `Gate-1` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-2: native `Vec<String>` array columns on `MachineCard`, v1 JSON/mDNS compatibility preserved across all 3 OS targets (`F-08`). |
| `WP-2.5` | `S²` | W2 | E | Mid | `DONE` | `Gate-1` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-2: `nested_keys` removed; native bounded `locally` + `with`/`without` joins with child source policy enforcement (`F-09`). |
| `Gate-2` | `Coord` | W2 | — | High | `DONE` | `WP-2.1`..`WP-2.5` | Antigravity (2026-12-25) | Working tree | Independent audit + 645 workspace tests (`--test-threads=1`, 0 failed) + strict Clippy (0 warnings) + spotless `LinqR` tree. Triaged `F-05`..`F-11`; unlocked Wave 3 (`WP-3.1`..`3.3` in `LinqR`). |
| `WP-3.1` | `LinqR` | W3 | A | Mid | `DONE` | `Gate-2` | OpenAI/GPT-6 (2026-12-25) | LinqR tree | Audited by Coordinator: `CodecErgonomics` (`F-01`) + `analytics` `groupby`/`aggregate` (`F-07`), strict defaults preserved, 0 S² leaks, doctests & Clippy green. |
| `WP-3.2` | `LinqR` | W3 | B | Small | `DONE` | `Gate-2` | OpenAI/GPT-6 (2026-12-25) | LinqR tree | Audited by Coordinator: `HotCodecCache::scoped(scope_key, epoch)` bounded FIFO cache (`F-02`), concurrent insert convergence, 0 S² leaks, tests & Clippy green. |
| `WP-3.3` | `LinqR` | W3 | C | Mid | `DONE` | `Gate-2` | OpenAI/GPT-6 (2026-12-25) | LinqR tree | Audited by Coordinator: `linqr_wire::federated::{merge_responses, strip_fields}` (`F-03`), exact `i128`/`Decimal` checked sums, honest refusals, 114 tests + `cargo tree` pure. |
| `WP-3.4` | `S²` | W3 | A | Mid | `DONE` | `WP-3.1`..`WP-3.3` | OpenAI/GPT-6 (2026-12-25) | Working tree | Verified at Gate-3: adopted `CodecErgonomics`, `HotCodecCache::scoped`, `federated::{merge_responses, strip_fields}`; net −96 lines (`linq_parser.rs` −168); global fleet `group_by`/aggregates + 5,000-group completeness guard; 649 tests green. |
| `Gate-3` | `Coord` | W3 | — | High | `DONE` | `WP-3.4` | Antigravity (2026-12-25) | Both trees | Independent dual-repo canary: `LinqR` 114 tests + doctests & `S²` 649 tests (`--test-threads=1`) + strict Clippy (0 warnings) + glue-deletion verified. Wave 4 unlocked. |
| `WP-4.1` | `S²` | W4 | A | Mid | `DONE` | `Gate-3` | OpenAI/GPT-6 (2026-12-25) | Working tree | Audited by Coordinator: `verify_rules` 4/4 (`Proof::Proven`, `materialize()`, `except()`), `linqr/verify` strictly in `[dev-dependencies]`, 0 warnings. |
| `WP-4.2` | `S²` | W4 | B | Mid | `DONE` | `Gate-3` | OpenAI/GPT-6 (2026-12-25) | Working tree | Audited by Coordinator: `adapter`/`pipeline` split, `default = ["media", "fleet"]`, `--no-default-features` 101 tests + strict Clippy green. |
| `WP-4.3` | `S²` | W4 | C | Mid | `DONE` | `Gate-3` | OpenAI/GPT-6 (2026-12-25) | Working tree | Audited by Coordinator: opt-in `history` (`linqr-sqlite`), 0 SQLite in default `s2-cli`, `Dataset::verify()`, atomic ring-buffer cap, LAN veiling, 8/8 history tests + `F-12` logged. |
| `WP-4.4` | `Both` | W4 | A | Small | `DONE` | `WP-4.1`..`WP-4.3` | OpenAI/GPT-6 (2026-12-25) | Both trees | Audited by Coordinator: 5 S² docs refreshed, checked `quick_units` (`F-08`) in `LinqR/docs/QUICKSHEET.md`, `Case-study-S2.md` published & linked, 39 doc tests + 142 links verified. |
| `Gate-4` | `Coord` | W4 | — | High | `DONE` | `WP-4.4` | Antigravity (2026-12-25) | Both trees | Final dual-repo audit PASSED: `LinqR` 153 tests + pure `cargo tree`; `S²` 653 default + 101 minimal + 8 history + 4 `verify` proofs + strict Clippy 0 warnings + 0 `Permit::unrestricted()` + 0 SQLite in default `s2-cli`. Epic COMPLETE. |

---

## Friction & Upstream Queue (S² → LinqR Dogfooding Log)

Workers: if you hit a LinqR ergonomic limitation or missing general primitive while implementing an S² WP, append a row here instead of writing large local workarounds.

| ID | Found In | Target Crate | Summary of Friction / Candidate Primitive | Target WP | Status |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `F-01` | Baseline audit | `linqr-codec` | S² `linq_parser.rs` hand-rolls case-insensitive string op remapping, leaf column aliases, multi-`where` merging, and hyphenated enum normalization (`~1,500+` lines of glue). | `WP-3.1` | Resolved (verified at Gate-3) |
| `F-02` | Baseline audit | `linqr-codec` | S² maintains custom `HotCodecCache` + `policy_epoch` invalidation in `crates/s2-engine/src/codec.rs`; general multi-tenant apps need epoch/permit-keyed codec caching. | `WP-3.2` | Resolved (verified at Gate-3) |
| `F-03` | Baseline audit | `linqr-wire` | S² fleet `FleetOrderScope::Global` hand-merges peer `WireResponse`s and currently rejects `group_by`/`aggregate`; a domain-agnostic federated `WireResponse` merge helper generalizes this cleanly. | `WP-3.3` | Resolved (verified at Gate-3) |
| `F-04` | `WP-0.1` baseline | `s2-engine` consuming `linqr-codec` | LinqR `8290895` added `CodecError::DisallowedField`. At `209b36a`, `adapters/linqr-codec/src/parser/mod.rs:121` emits it for a visible field forbidden in a clause. S² `codec_err_to_s2` now distinguishes it from unknown fields and uses only the supplied clause-specific `valid_fields` for hints. | `WP-0.1` (authorized narrow fix) | Resolved (verified at Gate-0) |
| `F-05` | Pre-split `s2-web` parity test | `linqr-wire` / `linqr-stream` | Keyed selection rejects `order_by` and `KeyedView` returns baselines in key order. S² validates the complete selection, uses a bounded LinqR query with an overflow sentinel for ordered inventories, and preserves initial presentation order through reconciliation. Consider native ordered complete selections with a presentation-ordered baseline to avoid a second compilation and initial copy. | LinqR v0.3 backlog | Triaged at Gate-2 (deferred post-epic) |
| `F-06` | `WP-1.4` | `linqr-wire` / `linqr-tracing` | `rows.observe(monitor).ask(&prepared)` fails E0277 because `PreparedAnswer` is not an `AskTarget` under reporting. An observed prepared answer with error kinds instead of formatted errors would allow native lifecycle reporting. S² uses `TracingMonitor` for start and emits elapsed time, counts and status on completion. | LinqR v0.3 backlog | Triaged at Gate-2 (deferred post-epic) |
| `F-07` | `WP-1.3` | `linqr-codec` | `groupby`, `group_by` and `aggregate` return `UnknownToken` while the wire AST supports them. S² registers host keywords for grouping fields and the native JSON measure map (or `count`). An upstream codec spelling would remove this bridge. `per_group`, `page` and `cursor` pass through natively. | `WP-3.1` | Resolved (verified at Gate-3) |
| `F-08` | `WP-2.4` | `linqr` docs | `docs/QUICKSHEET.md` covers `Vec<T>` operations but has no `#[linqr(transparent)]` or `Duration` example demonstrating scalar wire units and serde round trips. Add a transparent MiB/Pid and numeric duration example. S² keeps its existing numeric contracts. `uptime_secs` is a rollup field, timestamps are instants, and `MachineCard` has no duration column. | `WP-4.4` | Resolved (verified at Gate-4) |
| `F-09` | `WP-2.5` | `linqr-wire` / `linqr` | A permitted `PreparedAnswer` presents `WireResponse::Rows` as JSON. No documented direct binding of that filtered branch to `locally`. S² projects just the permitted join key and uses bounded typed key rows to preserve case folding and parent order. A typed prepared branch would remove those allocations. | LinqR v0.3 backlog | Triaged at Gate-2 (deferred post-epic) |
| `F-10` | `WP-2.2` | `linqr-stream` | ADR 0059 defers sustained conditions. Sliding counts cannot identify uninterrupted per-key membership, especially with no new arrivals. S² retains one start instant and latest projected row per matching metric, clearing on absence or recovery. Consider a bounded keyed sustained operator with explicit ticks. | LinqR v0.3 backlog | Triaged at Gate-2 (deferred post-epic) |
| `F-11` | `WP-2.3` | `linqr-fs` | `Entries::signals()` reports directory invalidations as `()`. Single-file consumers must recheck signatures or contents on unrelated activity and coalesce split writes. A literal path invalidation API that survives replace-by-rename would help image and policy subscribers. | LinqR v0.3 backlog | Triaged at Gate-2 (deferred post-epic) |
| `F-12` | `WP-4.3` | `linqr-sqlite` | `create_table` and `Dataset::verify` enforce the live entity key as unique. A time series needs repeated IDs with a separate observation key. The driver also lacks a bounded append operation. S² uses verified typed ingestion and a sequence-keyed SQLite archive with atomic eviction. Consider a managed history mapping with an independent row key and retention limit. | LinqR v0.3 backlog | Triaged at Wave 4 code audit (deferred post-epic) |

---

## Coordinator Evaluation Log

| Date | Gate / WP | Reviewer / Model | Verdict | Findings / Action Items |
| :--- | :--- | :--- | :--- | :--- |
| 2026-12-25 | Epic Setup | Antigravity (Coordinator) | `INITIALIZED` | Created portable epic kit, ledger, work packages, and copy-paste worker prompts across S² and LinqR. `WP-0.1` and `WP-0.2` are `READY`. |
| 2026-12-25 | `WP-0.1` / `F-04` | Antigravity (Coordinator) | `AUTHORIZED_FIX` | Audited `WP-0.1` split (`lib.rs` 9,126 -> 730 lines, 5 exec modules + `tests.rs`): zero compile errors in split files, clean escalation on `F-04`. Authorized narrow fix in `crates/s2-engine/src/codec.rs` (`codec_err_to_s2` match arm for `CodecError::DisallowedField` + unit test) so `WP-0.1` can run full verification and transition to `NEEDS_REVIEW`. |
| 2026-12-25 | `Gate-0` (`WP-0.1`, `WP-0.2`) | Antigravity (Coordinator) | `PASSED` | Audited both mechanical splits (`s2-engine/lib.rs` 9,126->730; `s2-web/lib.rs` 9,264->406), `F-04` (`codec_err_to_s2` clause-specific `DisallowedField`), and `F-05` (`inventory_reader` complete validation + `MAX_WATCH_ROWS+1` overflow sentinel + post-validation ordered baseline). Independently verified full workspace tests (`--test-threads=1`), strict Clippy `-D warnings` across Windows/Linux musl/FreeBSD, and spotless `LinqR` git tree. Marked `WP-0.1`, `WP-0.2`, `Gate-0` `DONE` and unlocked Wave 1 (`WP-1.1`, `WP-1.3`, `WP-1.4` -> `READY`). |
| 2026-12-25 | `Gate-1` Interim (`WP-1.1`..`1.4`) | Antigravity (Coordinator) | `PARTIAL_PASS` | Audited `permits.rs`, `query_exec.rs`, `routes/mod.rs`, `lib.rs`, zero remaining `Permit::unrestricted()`, clean `LinqR` tree, `F-06`/`F-07`. Marked `WP-1.3` and `WP-1.4` `DONE`. Set `WP-1.1` & `WP-1.2` to `CHANGES_REQUESTED` with explicit scope authorization for 3 surgical security closures before `Gate-1` sign-off: (1) wire HTTP MCP `tools/list`, `s2_discover`, and caller-scoped structured `s2_exec` in `crates/s2-web/src/routes/mod.rs`, (2) route `S2Engine::describe_domain` in `crates/s2-engine/src/lib.rs` through `self.permitted_domain(domain)`, (3) propagate caller ring (instead of hardcoded `TrustRing::Local`) into `finish_typed_wire_query` across `query_exec.rs`, `namespace_exec.rs`, and `resources.rs`, with non-local caller regression tests. |
| 2026-12-25 | `Gate-1` Final (`WP-1.1`..`1.4`) | Antigravity (Coordinator) | `PASSED` | Verified all 3 security closures (`handle_mcp_jsonrpc` top-level `engine.for_caller`, `S2Engine::describe_domain` delegation, `finish_typed_wire_query` caller-ring propagation). Independently verified 0 `Permit::unrestricted()` calls, spotless `LinqR` tree, 629 workspace tests (`--test-threads=1`, 0 failed), strict Clippy `-D warnings` (0 warnings). Marked `WP-1.1`, `WP-1.2`, and `Gate-1` `DONE`; unlocked Wave 2 (`WP-2.1`..`WP-2.5` -> `READY`). |
| 2026-12-25 | `Gate-2` (`WP-2.1`..`2.5`) | Antigravity (Coordinator) | `PASSED` | Audited all 5 Wave 2 packages: native `Vec<String>` arrays, `nested_keys` deleted in favor of bounded `locally` + `with`/`without`, shared `Router<T>` + `route_cdc` + 0% idle teardown, deterministic `Feed::window` + `TimedInput` (zero sleeps), `linqr-fs` media notifications + opt-in `S2_POLICY_HOT_RELOAD=1` (1 MiB cap, strict JSON). Independently verified 645 workspace tests (`--test-threads=1`, 0 failed), strict Clippy (0 warnings), 0 `Permit::unrestricted()`, spotless `LinqR` tree. Triaged `F-07` into `WP-3.1`, `F-08` into `WP-4.4`, and `F-05`/`F-06`/`F-09`/`F-10`/`F-11` to LinqR v0.3 backlog. Marked `WP-2.1`..`2.5` and `Gate-2` `DONE`; unlocked Wave 3 (`WP-3.1`..`3.3` in `LinqR` -> `READY`). |
| 2026-12-25 | `Wave 3` LinqR API Audit (`WP-3.1`..`3.3`) | Antigravity (Coordinator) | `PASSED` | Audited `LinqR` diff (`adapters/linqr-codec` and `adapters/linqr-wire` only; 0 edits in `core/` or `storage/`; 0 S² leaks; 0 `unsafe`). Verified `CodecErgonomics` + `analytics` (`WP-3.1`), `HotCodecCache::scoped` (`WP-3.2`), and `federated::{merge_responses, strip_fields}` (`WP-3.3` with exact `i128`/`Decimal` checked sums & honest refusals). Independently verified 114 tests + doctests, strict Clippy (0 warnings), and pure `cargo tree -p linqr -e normal`. Marked `WP-3.1`..`3.3` `DONE` and unlocked `WP-3.4` (`S²`) -> `READY`. |
| 2026-12-25 | `Gate-3` Dual-Repo Canary (`WP-3.4`) | Antigravity (Coordinator) | `PASSED` | Audited `WP-3.4` (`codec.rs`, `linq_parser.rs`, `fleet_exec.rs`): confirmed legacy `needs_case_insensitive_remap`/`remap_filter_ops` deleted, `CodecErgonomics` + automatic leaf aliases + `HotCodecCache::scoped` + `federated::{merge_responses, strip_fields}` active, and honest 5,000-group completeness refusal in `FleetOrderScope::Global`. Independently verified dual-repo canary (`LinqR` 114 tests + doctests; `S²` 649 tests `--test-threads=1`, strict Clippy 0 warnings). Closed `F-01`/`F-02`/`F-03`/`F-07`, marked `WP-3.4` & `Gate-3` `DONE`, unlocked Wave 4 (`WP-4.1`..`4.3` -> `READY`). |
| 2026-12-25 | `Wave 4` Code Audit (`WP-4.1`..`4.3`) | Antigravity (Coordinator) | `PASSED` | Audited `s2-engine/Cargo.toml`, `tests/verify_rules.rs` (4/4 formal `Proof::Proven`/`materialize`/`except`), feature gating (`default = ["media", "fleet"]`, `--no-default-features` 101 tests + Clippy), and `history.rs` (opt-in `linqr-sqlite`, 0 SQLite in default `s2-cli`, `Dataset::verify()`, atomic ring-buffer eviction, `0o700` Unix dir, LAN veiling, 8/8 tests). Triaged `F-12` to LinqR v0.3 backlog. Marked `WP-4.1`..`4.3` `DONE` and unlocked final `WP-4.4` -> `READY`. |
| 2026-12-25 | `Gate-4` Final Release Audit (`WP-4.4`) | Antigravity (Coordinator) | `PASSED` | Audited `Case-study-S2.md`, `QUICKSHEET.md` checked `quick_units` snippet (`F-08`), S² docs (clean prose, zero PII/AI filler), and full dual-repo verification (`LinqR`: 39 doc-tests + 114 codec/wire tests, pure `cargo tree -p linqr -e normal`, 0 edits to `core/`/`storage/`; `S²`: 653 default workspace + 101 `--no-default-features` + 8 `--features history` + 4 `verify_rules`, strict Clippy 0 warnings, 0 `Permit::unrestricted()`, 0 SQLite in default `s2-cli`). Marked `WP-4.4`, `F-08`, and `Gate-4` `DONE`. Epic COMPLETE. |

---

## Session Handoff Log (Append-Only)

Workers: append one compact block here before ending your session.

```markdown
### YYYY-MM-DD — <WP-ID> — <Provider / Model>
- **Repo:** `S²` | `LinqR`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW` (or `IN_PROGRESS` if paused)
- **Files touched:** `path/a.rs`, `path/b.rs`
- **Tests & Checks:** `<command>` -> `<pass/fail summary>`
- **Friction / Notes:** `None` (or `Logged F-04`)
- **Suggested next WP:** `<WP-ID>`
```

### 2026-12-25 — Epic Bootstrap — Antigravity (Coordinator)
- **Repo:** `S²` (+ git-ignored pointer in `LinqR/.tmp/ACTIVE_EPIC.md`)
- **Status transition:** Initialized (`WP-0.1`, `WP-0.2` set to `READY`)
- **Files touched:** `docs/epics/s2-linqr-modernization/{README.md,LEDGER.md,WORK_PACKAGES.md,WORKER_PROMPT.md}`, `../LinqR/.tmp/ACTIVE_EPIC.md`
- **Tests & Checks:** Documentation/plan bootstrap only (no Rust code changed).
- **Friction / Notes:** Pre-seeded `F-01`, `F-02`, `F-03` from baseline codebase audit.
- **Suggested next WP:** `WP-0.1` and `WP-0.2` (can run in parallel on cheaper models).

### 2026-12-25 — WP-0.1 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `READY` → `IN_PROGRESS` (paused on `F-04`).
- **Files touched:** `crates/s2-engine/src/{lib,doctor_exec,fleet_exec,namespace_exec,query_exec,workload_exec,tests}.rs` and this ledger.
- **Structural verification:** `lib.rs` shrank from 9,126 to 730 lines. Source hashes matched the pre-split working tree for all five execution modules, retained code, existing exports and 47 moved tests after reversing module wiring, imports, internal visibility and test indentation.
- **Tests & Checks:** 0/3 WP checks passed. `cargo test -p s2-engine -- --test-threads=1` failed before and after the split. `cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings` and `cargo check --workspace --all-targets` failed with the same E0004. 0/3 repository gates passed. Serial workspace tests, strict workspace Clippy and `scripts/build-release.ps1 -Check` stopped on E0004. No tests ran or release targets completed.
- **Friction / Notes:** Logged `F-04`. LinqR `dev` at `209b36a` was clean and read-only. Relevant changes since M12.4 include transparent newtypes (`b478c53`), tracing and wire `per_group` (`8e5baf1`), array columns (`a7787bf`), non-equijoins (`9152486`), signed durations (`9b8eeb9`) and analytic windows (`f2a9a09`).
- **Suggested next WP:** Resume `WP-0.1` verification after resolving `F-04`. `WP-0.2` remains ready.

### 2026-12-25 — WP-0.1 / F-04 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` → `NEEDS_REVIEW`.
- **Files touched:** `crates/s2-engine/src/{codec,watch}.rs` and this ledger, following the split above.
- **Tests & Checks:** `cargo test -p s2-engine -- --test-threads=1` passed 120 unit and 3 integration tests (0 failed, 0 ignored, 0 doc tests). `cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings` and `cargo check --workspace --all-targets` both passed. 3/3 checks, 0 warnings.
- **Friction / Notes:** Fixed `F-04` with populated and empty allowed-field hint coverage. Applied the user-authorized Clippy let-chain in watch baseline initialization. A separate workspace run found a pre-split web parity failure on ordered keyed snapshots (47/48 web tests passed).
- **Suggested next WP:** `WP-0.2`.

### 2026-12-25 — Wave 0 ordered watch parity / F-05 — OpenAI/GPT-6
- **Repo:** `S²`
- **Files touched:** `crates/s2-engine/src/watch.rs` and this ledger. Separate from the mechanical web split, under the user's authorization to fix verification blockers.
- **Tests & Checks:** Before web edits, `cargo test -p s2-web -- --test-threads=1` improved from 47/48 to 48/48 with the original assertions. Engine rerun passed 121 unit and 3 integration tests, 0 failed, 0 ignored. Strict engine Clippy passed.
- **Friction / Notes:** Logged `F-05`. Ordered inventories use LinqR to sort rows before keyed reconciliation. Initial emission preserves that order only after successful validation. Added a regression test for hidden keys, overflow and rejected partial snapshots. LinqR unchanged.

### 2026-12-25 — WP-0.2 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` → `NEEDS_REVIEW`.
- **Files touched:** `crates/s2-web/src/{lib,auth,console_ui,sse,tests}.rs`, `crates/s2-web/src/routes/{mod,query,watch,media,fleet,meta}.rs` and this ledger.
- **Structural verification:** Web `lib.rs` went from 9,264 to 406 lines. All 11 source comparisons matched after accounting for module wiring, imports, internal visibility, SSE extraction and test indentation. Existing assertions, router URLs, HTTP statuses, auth checks and embedded assets preserved.
- **Tests & Checks:** 3/3 passed with 0 warnings. `cargo test -p s2-web -- --test-threads=1` passed 48/48 before and after the split (0 failed, 0 ignored, 0 doc tests). `cargo clippy -p s2-web --all-targets --no-deps -- -D warnings` and `cargo check --workspace --all-targets` passed.
- **Repository verification:** `cargo test --workspace -- --test-threads=1` passed 611, failed 0, ignored 1 (Windows adapter). `cargo clippy --workspace --all-targets --no-deps -- -D warnings` and `scripts/build-release.ps1 -Check` passed. All three x86_64 artifacts (Windows, Linux musl, FreeBSD) matched `dist/SHA256SUMS.txt`.
- **Friction / Notes:** See separate `F-05` engine fix above. No further friction during the web split.
- **Suggested next WP:** Coordinator review of both packages at `Gate-0`. No downstream work started.

### 2026-12-25 — WP-1.1 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`.
- **Files touched:** `crates/s2-engine/src/{lib,permits,query_exec,watch}.rs`, `crates/s2-web/src/routes/{query,watch}.rs` and this ledger.
- **Tests & Checks:** `cargo test -p s2-engine permits -- --test-threads=1` passed 5/5. Serial workspace tests passed 616, failed 0, ignored 1. Strict workspace Clippy passed with 0 warnings.
- **Friction / Notes:** Bound the caller to query and watch execution. Veils conceal sensitive projections and guards reject predicate and ordering probes. Mesh retains operational fields. No LinqR edits.
- **Suggested next WP:** `WP-1.2` per the user’s explicit Wave 1 sequence, with coordinator sign-off deferred to Gate-1.

### 2026-12-25 — WP-1.2 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`.
- **Files touched:** `crates/s2-engine/src/{query_exec,codec}.rs`, `crates/s2-cli/src/mcp.rs`, `crates/s2-web/src/routes/meta.rs` and this ledger.
- **Tests & Checks:** `cargo test -p s2-engine -p s2-cli -p s2-web -- --test-threads=1` passed 227/227. Strict workspace Clippy passed with 0 warnings.
- **Friction / Notes:** Permit-derived discovery is wired into stdio MCP and the web codec catalog. Scope decision pending for the existing `describe_domain` in engine `lib.rs` and HTTP MCP in web `routes/mod.rs`. These two entry points are outside the WP list. Review required before Gate-1.
- **Suggested next WP:** `WP-1.4` per the requested sequence.

### 2026-12-25 — WP-1.4 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`.
- **Files touched:** `Cargo.toml`, `crates/s2-engine/{Cargo.toml,src/query_exec.rs}` and this ledger.
- **Tests & Checks:** `cargo test -p s2-engine tracing -- --test-threads=1` passed 1/1, strict workspace Clippy passed with 0 warnings.
- **Friction / Notes:** Logged `F-06`. LinqR monitor starts plus measured S² completion events for successful, veiled and rejected requests. Subscriber captured span and event fields without the sentinel.
- **Suggested next WP:** `WP-1.3`.

### 2026-12-25 — WP-1.3 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`.
- **Files touched:** `crates/s2-engine/src/{lib,codec,query_exec,linq_parser}.rs`, `crates/s2-cli/src/render.rs`, `crates/s2-web/src/routes/query.rs` and this ledger.
- **Tests & Checks:** `cargo test --workspace -- --test-threads=1` passed 625, failed 0, ignored 1. `cargo clippy --workspace --all-targets --no-deps -- -D warnings` passed without warnings. CLI and loopback HTTP checks traversed consecutive pages and exercised grouping and Top-K. Stdio and HTTP MCP page checks passed.
- **Friction / Notes:** Logged `F-07`. V1 JSON uses `query_page`. LinqR frames new NDJSON, SSE, CBOR and CBOR-seq page responses. Human output lists continuation cursors and aggregate names. Public HTTP command discovery now uses `permitted_domain`. The HTTP MCP handler in `routes/mod.rs` still needs the scope decision recorded under WP-1.2. Global fleet grouping unchanged.
- **Suggested next WP:** Coordinator Gate-1 review. No Wave 2 work started.

### 2026-12-25 — Wave 1 final verification — OpenAI/GPT-6
- **Status:** All four packages are `NEEDS_REVIEW`. `Gate-1` remains with the coordinator.
- **Tests & Checks:** After WP-1.3, `cargo test --workspace -- --test-threads=1` passed 625, failed 0, ignored 1. `cargo clippy --workspace --all-targets --no-deps -- -D warnings` passed. `scripts/build-release.ps1 -Check` passed. All 3 x86_64 artifacts matched the SHA256 manifest.
- **Outstanding scope and privacy review:** Loopback HTTP MCP returned pages, but `tools/list` lacked the compact domain index and `s2_discover` lacked `wire_tool`. The structured HTTP MCP query path also calls the unscoped engine. Bind it to the resolved caller in `crates/s2-web/src/routes/mod.rs`. Route `S2Engine::describe_domain` through the new builder in `crates/s2-engine/src/lib.rs` to cover internal and batched calls. These edits fall outside WP-1.2's file list. The direct HTTP command path in `routes/query.rs` already uses the permitted builder. Verify the HTTP MCP changes with non-local callers before approval.
- **Upstream:** F-06 and F-07 are logged. No LinqR files changed.

### 2026-12-25 — WP-1.1 and WP-1.2 Gate-1 revisions — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** Both `CHANGES_REQUESTED` -> `IN_PROGRESS` -> `NEEDS_REVIEW`.
- **Files touched:** `crates/s2-engine/src/{lib,query_exec,namespace_exec,resources}.rs`, `crates/s2-web/src/{routes/mod,tests}.rs`, `docs/epics/s2-linqr-modernization/LEDGER.md`.
- **Coverage:** Four new regressions cover batched describe, typed GPU inventory, HTTP MCP discovery and structured execution. LAN discovery omits `exe_path` from the descriptor and `wire_tool`. LAN projections redact it and predicates fail. Typed GPU reads redact `native_instance_id` for Mesh and Lan, deny predicates and reject Off at the source.
- **Tests & Checks:** `cargo test --workspace -- --test-threads=1` passed 629, failed 0, ignored 1 (Windows adapter). Engine passed 134 unit and 3 integration tests. Web passed 51. `cargo clippy --workspace --all-targets --no-deps -- -D warnings` passed with 0 warnings. `scripts/build-release.ps1 -Check` passed for Windows, Linux musl and FreeBSD x86_64. All 3 SHA256 checks passed.
- **Friction / Notes:** No new friction. No LinqR changes.
- **Suggested next WP:** Coordinator final `Gate-1` review. Wave 2 remains blocked.

### 2026-12-25 — WP-2.4 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** `s2-spec/src/{domains,schema,lib,fleet_query,workload}.rs`, `s2-engine/src/{adapter,tests}.rs`, `s2-fleet/src/{http_client,koi,lib}.rs`, `s2-cli/src/{mcp,render}.rs`, `s2-web/src/tests.rs`, ledger.
- **Tests & Checks:** `cargo test --workspace -- --test-threads=1` 631 passed, 0 failed, 1 ignored. `scripts/build-release.ps1 -Check` 3/3 targets passed, zero warnings.
- **Friction / Notes:** F-08. Native vector membership and length, v1 CSV output, CSV/array input and bounded mDNS round trips. Two extra spec test fixtures authorized. Extra Linux `--all-targets` Clippy reported existing `items_after_test_module` in `logind.rs`, outside the release gate.
- **Suggested next WP:** `WP-2.5`

### 2026-12-25 — WP-2.5 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** `crates/s2-engine/src/{query_exec,linq_parser}.rs`, ledger.
- **Tests & Checks:** `cargo test -p s2-engine -- --test-threads=1` 141 passed (138 unit, 3 integration), 0 failed or ignored. `cargo clippy --workspace --all-targets --no-deps -- -D warnings` passed, 0 warnings.
- **Friction / Notes:** F-09. Native bounded `locally` with `with` and `without` for exports, dependencies, service processes and process sockets. Child source policy checked before acquisition.
- **Suggested next WP:** `WP-2.1`

### 2026-12-25 — WP-2.1 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** `Cargo.toml`, `crates/s2-engine/src/{watch,lib}.rs`, ledger. Authorized WP-2.4 follow-up moved only the `logind.rs` test module.
- **Tests & Checks:** `cargo test -p s2-engine watch -- --test-threads=1` 18 passed, 0 failed or ignored. `cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings` passed, 0 warnings.
- **Friction / Notes:** One sampler per engine/domain/cadence/point. Per-subscriber permits, ordered initial views, bounded queues and silent projected deltas. Last drop aborts the sampler. In-flight blocking service waits are capped at 250 ms. No new LinqR friction. Extra Linux adapter cross-target Clippy now passes with `--all-targets`.
- **Suggested next WP:** `WP-2.2`

### 2026-12-25 — WP-2.2 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** `crates/s2-engine/src/{watch,transitions,linq_parser,tests}.rs` (two approved test constructors), ledger.
- **Tests & Checks:** `cargo test -p s2-engine window -- --test-threads=1` 4 passed. `cargo test -p s2-engine transitions -- --test-threads=1` 7 passed (overlapping filters), 0 failures or ignores. `cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings` passed, 0 warnings.
- **Friction / Notes:** F-10. `window 10m at_least 3` counts matching changes, excluding snapshots and exits. `watch metrics where current_value > 80 for 10s` fires once per sustained match on a fresh sample. `within` limits lifetime. Both states capped at 5000. Explicit replay timestamps, no sleeps in new tests.
- **Suggested next WP:** `WP-2.3`

### 2026-12-25 — WP-2.1 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** `crates/s2-engine/src/watch.rs`, ledger.
- **Tests & Checks:** `cargo test -p s2-engine watch -- --test-threads=1` 19 passed. `cargo test -p s2-engine system_events -- --test-threads=1` 3 passed. Both 0 failed or ignored. `cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings` passed, 0 warnings.
- **Friction / Notes:** WP-2.3 combined tests exposed a WP-2.1 lag regression. Native lag now resets reconciliation views and schedules a silent baseline, keeping buffered arrivals and live subscribers.
- **Suggested next WP:** Resume `WP-2.3`.

### 2026-12-25 — WP-2.3 — OpenAI/GPT-6
- **Repo:** `S²`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** Workspace, engine and web `Cargo.toml`, `crates/s2-engine/src/pipeline.rs`, `crates/s2-web/src/{auth,lib}.rs`, ledger.
- **Tests & Checks:** `cargo test -p s2-engine -p s2-web -- --test-threads=1` 202 passed (146 engine unit, 3 integration, 53 web), 0 failed or ignored. `cargo clippy --workspace --all-targets --no-deps -- -D warnings` passed, 0 warnings.
- **Friction / Notes:** F-11. The raw image stream attaches on first demand and falls back to timed signature checks only if attachment fails. `S2_POLICY_HOT_RELOAD=1` opts server listeners into strict reload with a 1 MiB limit. Tests verify one epoch bump, malformed edit retention and image watcher release.
- **Suggested next WP:** Coordinator `Gate-2` review after workspace checks.

### 2026-12-25 — Wave 2 final verification — OpenAI/GPT-6
- **Status:** `WP-2.4`, `WP-2.5`, `WP-2.1`, `WP-2.2` and `WP-2.3` are `NEEDS_REVIEW`. Coordinator owns `Gate-2`. No LinqR edits or Wave 3 work.
- **Tests & Checks:** `cargo test --workspace -- --test-threads=1` passed 645, failed 0, ignored 1 (Windows adapter). `cargo clippy --workspace --all-targets --no-deps -- -D warnings` passed with zero warnings. `.\scripts\build-release.ps1 -Check` passed strict host and cross-target Clippy and 3/3 x86_64 builds (Windows, Linux musl, FreeBSD). All 3 SHA256 checks matched `dist/SHA256SUMS.txt`.
- **Coordinator checks:** Exercise `watch events window 10m at_least 3`, `watch metrics where current_value > 80 for 10s`, and server opt-in `S2_POLICY_HOT_RELOAD=1`. The shared router aborts on last drop. A blocking OS service wait already in progress can finish within its 250 ms slice. The raw image watch uses notifications with a fallback on attachment failure.
- **Wave 3 triage:** `F-08` transparent units and wire documentation, `F-09` binding filtered typed rows to local joins, `F-10` sustained per-key membership with explicit time, `F-11` single-file invalidations across atomic replacements.

### 2026-12-25 — WP-3.1 — OpenAI/GPT-6
- **Repo:** `LinqR`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** `adapters/linqr-codec/{src/lib.rs,src/parser,src/format.rs,tests/ergonomics.rs,README.md}` and this ledger.
- **Tests & Checks:** `cargo test -p linqr-codec` 39 passed. `cargo test -p linqr-codec -p linqr-wire` 103 passed, 0 failed, 0 ignored. Both standalone and combined `cargo clippy --all-targets -- -D warnings` checks passed with 0 warnings. `cargo tree -p linqr -e normal` unchanged.
- **Friction / Notes:** F-01 and F-07. `CodecBuilder::ergonomics` and `column_alias` opt into text conventions. `analytics` enables `groupby`/`group_by`, `aggregate count` and quoted named wire measures. Strict defaults preserve host keywords. Compile the result with the same permit for type and veil enforcement.
- **Suggested next WP:** `WP-3.2`

### 2026-12-25 — WP-3.2 — OpenAI/GPT-6
- **Repo:** `LinqR`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** `adapters/linqr-codec/{src/cache.rs,src/lib.rs,tests/scoped_cache.rs,README.md}` and this ledger.
- **Tests & Checks:** `cargo test -p linqr-codec` 43 passed. `cargo test -p linqr-codec -p linqr-wire` 107 passed, 0 failed, 0 ignored. Both standalone and combined `cargo clippy --all-targets -- -D warnings` checks passed with 0 warnings. `cargo tree -p linqr -e normal` unchanged.
- **Friction / Notes:** F-02. `HotCodecCache::scoped(scope_key, epoch)` shares bounded FIFO capacity and stats. Concurrent inserts converge on the stored Arc. Clear rejects in-flight stale insertions. Scope partitions reuse, while the codec and execution permit still own access decisions.
- **Suggested next WP:** `WP-3.3`

### 2026-12-25 — WP-3.3 — OpenAI/GPT-6
- **Repo:** `LinqR`
- **Status transition:** `IN_PROGRESS` -> `NEEDS_REVIEW`
- **Files touched:** `adapters/linqr-wire/{src/lib.rs,src/federated.rs,README.md}`. Explicit crate-level unsafe prohibition in both adapter roots and this ledger.
- **Tests & Checks:** `cargo test -p linqr-wire` 71 passed. `cargo test -p linqr-codec -p linqr-wire` 114 passed, 0 failed, 0 ignored. Both standalone and combined `cargo clippy --all-targets -- -D warnings` checks passed with 0 warnings. `cargo tree -p linqr -e normal` unchanged.
- **Friction / Notes:** F-03. `federated::merge_responses` combines complete authorized partial answers using a stable heap merge, checked counts, OR, and grouped or summary count/sum/min/max. Callers must provide complete partials and order-preserving wire keys. Bare avg, incompatible variants, pages, distinct and per-group windows are refused. `strip_fields` removes injected sort fields without deleting siblings.
- **Suggested next WP:** Coordinator API audit before `WP-3.4`.

### 2026-12-25 — Wave 3 upstream compatibility canary — OpenAI/GPT-6
- **Status:** `WP-3.1`, `WP-3.2` and `WP-3.3` are `NEEDS_REVIEW`. `WP-3.4` remains untouched pending Coordinator API audit.
- **Tests & Checks:** From LinqR, `cargo test --manifest-path e:\repo\github\sylin-org\s2\Cargo.toml -p s2-engine -- --test-threads=1` passed 149 (146 unit and 3 integration), 0 failed, 0 ignored, 0 warnings. The only S² edit was this ledger.
- **Review focus:** F-01/F-07 opt-in grammar, F-02 cache partitioning and explicit epoch, F-03 merge input completeness, scalar wire ordering and refusals. No core or storage changes.
- **Additional LinqR verification:** Locked workspace tests, all-target warnings-denied build, workspace Clippy, strict documentation builds, feature checks, examples, benchmark validation, six dependency audits, wiki rendering and package dry run passed. Final core dependency tree matched the pre-edit baseline byte for byte. Live-only verification was not run because the four disposable database endpoints were not configured.

### 2026-12-25 — WP-3.4 — OpenAI/GPT-6
- **Repo** S² only. `IN_PROGRESS` -> `NEEDS_REVIEW`. No LinqR edits.
- **Physical line counts** under `crates/s2-engine/src/` including tests and blank lines. `codec.rs` 631 -> 658 (+27), `linq_parser.rs` 4391 -> 4223 (-168), `fleet_exec.rs` 516 -> 561 (+45). Total 5538 -> 5442 (-96).
- **Codec (F-01, F-02, F-07)** Enabled native analytics, aliases, repeated `where`, case-insensitive string operations and hyphenated enums. The shared `s2-shell` scope caches syntax at `current_policy_epoch()`. Caller grants remain execution-time decisions. Fleet forwarding preserves quoted aggregate JSON.
- **Fleet (F-03)** LinqR merges rows, scalar terminals, summaries and groups. S² retains host tie order and counts unique groups before global pagination. A peer at the 5,000-group cap is rejected because completeness is unknown. Only successful peers contribute. Failures remain visible.
- **Regression coverage** Four new tests exercise three-peer count/sum/min/max, summary count, grouped pagination, and query errors for avg, pages, cursors, distinct and per-group windows.
- **Verification** `cargo test --workspace -- --test-threads=1` passed 649, failed 0, ignored 1 in `s2-adapter-windows`. `cargo clippy --workspace --all-targets --no-deps -- -D warnings` passed. `.\scripts\build-release.ps1 -Check` passed Windows x86_64, Linux x86_64 musl and FreeBSD x86_64. All three strict Clippy checks and SHA-256 checks passed. Zero warnings.
- **Next** Coordinator dual-repo `Gate-3` review. Wave 4 remains blocked.

### 2026-12-25 — WP-4.1 — OpenAI/GPT-6
- **Repo** S². `IN_PROGRESS` -> `NEEDS_REVIEW`.
- `conditions.rs`, `readiness.rs`, `workload_exec.rs`, engine manifest and `tests/verify_rules.rs`. Shared production rules for continuity, readiness and pre-refresh verified/GPU eligibility. The final recommendation and doctor report formats are unchanged.
- Disjoint blocker/ready and critical/stable rules, strict tier implication, materialized boundary witnesses, and symmetric `except` candidate IDs. `verify` is a dev dependency only, absent from normal features.
- **Checks** `cargo test -p s2-engine --test verify_rules` 4/4. `cargo test -p s2-engine -- --test-threads=1` 157 passed including proofs, 0 failed, 0 ignored. Strict engine Clippy all targets passed with zero warnings.

### 2026-12-25 — WP-4.2 — OpenAI/GPT-6
- **Repo** S². `IN_PROGRESS` -> `NEEDS_REVIEW`.
- Split `adapter.rs` and `pipeline.rs` into focused modules. `HostIdentity` and `AuditSource` provide read-only traits implemented automatically by existing platform adapters. The CLI and web manifests are unchanged.
- Default `media` and `fleet` gate capture, DSP, muxing, workers, and scatter-gather. Command models, inventory and rule proofs remain available without defaults. Media-disabled builds report unsupported capture. `linqr-fs` is optional in the engine.
- **Checks** `--no-default-features` check and strict Clippy passed, 101 tests passed (0 failed, 0 ignored). Media-only and fleet-only test targets compiled. Workspace 653 passed, 0 failed, 1 ignored. Strict workspace Clippy and `.\scripts\build-release.ps1 -Check` passed all 3 targets with 0 warnings.

### 2026-12-25 — WP-4.3 — OpenAI/GPT-6
- **Repo** S². `IN_PROGRESS` -> `NEEDS_REVIEW`.
- Root, engine and CLI manifests, engine `history.rs` and `lib.rs`, CLI dispatch in `main.rs`. Feature `history` remains opt-in. The default normal dependency trees for engine, CLI and web have zero SQLite packages. No LinqR changes or direct rusqlite dependency.
- Local `history record processes` explicitly appends samples. `history processes orderby id take 10` reads an existing database. The default is `~/.s2/history.db` with 10,000 journal rows shared across seven telemetry domains, explicit host snapshots, receipts and transitions. No implicit recorder or worker thread. Only the handle owner can read raw journal payloads. Caller-scoped reads reuse live policy, `permit_for_ring` and `WireQuery`.
- `F-12` logged for Coordinator triage. The managed input schemas and journal use `Dataset::verify()` on open. SQLite triggers retain repeated live IDs under separate sequence keys and evict atomically. Archive schema drift fails closed. Live cursors, point keys and `having` are rejected for history.
- Six new tests cover projection parity, grouping, LAN veiling and predicate denial, mixed retention, reopen and schema drift. Also checked history-only core, history CLI all targets, default dependency trees and all 3 release checksums.
- Stop for Coordinator review before `WP-4.4`.
- **Checks** History filter 8 passed, full history engine 163 passed. Minimal engine 101 passed. Workspace 653 passed, 0 failed, 1 ignored (Windows adapter). Strict Clippy passed for history engine, history CLI and workspace. `.\scripts\build-release.ps1 -Check` passed all 3 targets with zero warnings.

### 2026-12-25 — WP-4.4 — OpenAI/GPT-6

- **Both repositories** `IN_PROGRESS` → `NEEDS_REVIEW`. Stopped for Coordinator `Gate-4` audit.
- **S²** Updated `README.md`, `SECURITY.md`, `docs/HOWTO.md`, `docs/CODEC.md` and `CONTINUATION.md`. Covered caller-scoped discovery and execution, tracing privacy, analytics and paging, joins and fleet limits, watches and policy reload, feature selection, rule proofs and local history retention.
- **LinqR** Added the `quick_units` example to `docs/QUICKSHEET.md` for `F-08`. Its only Rust change is the required registration in `docs/tests/cases.rs`. Added `docs/wiki/Case-study-S2.md` with links from the monitor tour and sidebar. No production code or manifest edits.
- **Verification** `cargo test --manifest-path ..\LinqR\Cargo.toml -p linqr-doc-tests` passed 39 (31 guide tests and 8 doctests). `cargo test --manifest-path ..\LinqR\Cargo.toml -p linqr-codec -p linqr-wire` passed 114. Both runs had 0 failures, 0 ignored and 0 warnings. The wiki renderer built 11 pages. All 142 relative links across 10 Markdown files resolved, including 35 heading anchors.
