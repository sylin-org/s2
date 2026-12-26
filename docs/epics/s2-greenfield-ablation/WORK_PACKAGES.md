# S² Greenfield Ablation & LinqR Sync — Work Package Specifications

Always check `LEDGER.md` first, claim your WP (`IN_PROGRESS`), record baseline line counts before editing, stay strictly inside `Allowed to Edit / Create`, and never edit `../LinqR`.

---

## Wave A — LinqR Sync & Single-Source-of-Truth Unification

### `GA-1` · Ablate Stale `/api/this/*`, `/api/exec`, and `Permit::unrestricted()` in `s2-spec/src/schema.rs` + Full 32-Entity `describe_tool` Parity
- **Wave:** WA · **Depends On:** None · **Recommended Tier:** Mid
- **Read First:**
  - `crates/s2-spec/src/schema.rs` (search for `unrestricted`, `/api/this`, `/api/exec`)
  - `crates/s2-engine/src/query_exec.rs` (`describe_tool`, `permitted_domain`, `discover_domain`, `wire_domains`)
  - `crates/s2-engine/src/codec.rs` (all 32 registered entities)
  - `crates/s2-engine/src/ask.rs`
- **Allowed to Edit / Create:**
  - `crates/s2-spec/src/schema.rs`
  - `crates/s2-engine/src/query_exec.rs`
  - `crates/s2-engine/src/ask.rs`
  - `crates/s2-engine/src/tests.rs` (only if existing test assertions check old `/api/this` strings)
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, `s2-web/ui/*`.
- **Concrete Deliverables:**
  1. Replace **all 21** dead `/api/this/*` and `POST /api/exec` `ExampleDescriptor.web` URLs in `crates/s2-spec/src/schema.rs` with canonical `/api/v1/s2` URLs (`GET /api/v1/s2?c=...` for reads/queries and `POST /api/v1/s2 {"c":"..."}` for mutations/dry-run).
  2. Eliminate **all 10** `Permit::<T>::unrestricted()` calls in `crates/s2-spec/src/schema.rs`! Build the base domain JSON schema directly from `T::schema()` (or an explicit `Schema`-only builder in `s2-spec`) so `s2-spec` never constructs an unrestricted `Permit`, while `s2-engine::permitted_domain` overlays the caller-scoped `Questions::schema` / `describe_tool` for every live request.
  3. Extend `S2Engine::describe_tool_for_entity(&self, entity: &str) -> Option<Value>` (sharing logic with `describe_tool`) so every typed Tier-0 collection registered in `s2_codec()` (`system.packages`, `system.conditions`, `system.power.*`, `system.diagnostics`, `system.audio.devices`, `system.display.monitors`, `system.console.vts`, `system.events`, `system.capability.transitions`, `system.session.inventory`, etc.) gets caller-permitted `wire_tool` schemas automatically.
  4. Sync `crates/s2-engine/src/ask.rs` catalog entries to include Wave 1–4 capabilities (`groupby`/`aggregate`/`per_group`, cursor `page`, `fleet/all global`, sliding-window `window ... at_least ...` / sustained `for ...`, and `history`) with zero `/api/this` or `/api/exec` references.
- **Required Tests:**
  1. `schema_examples_use_v1_s2_routes_exclusively` (iterate `CanonicalDomain::ALL`, assert zero `/api/this` or `/api/exec` strings appear in any `ExampleDescriptor.web`).
  2. `describe_tool_for_entity_covers_typed_namespaces_and_respects_caller_ring` (verify LAN caller omits veiled fields on typed namespace collections).
  3. Grep assertion check: zero occurrences of `Permit::.*unrestricted|unrestricted\(\)` anywhere in `crates/` (including `s2-spec`!).
- **Verification Commands:**
  ```powershell
  Select-String -Path crates\*\src\**\*.rs -Pattern "Permit::.*unrestricted|unrestricted\(\)|/api/this|/api/exec"
  cargo test --workspace -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Zero `unrestricted()` and zero `/api/this` or `/api/exec` anywhere in `crates/`, all tests & Clippy green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `GA-2` · Unify Stdio & HTTP MCP into One Shared `s2-engine::mcp` Module
- **Wave:** WA · **Depends On:** None (run after `GA-1` if on one agent) · **Recommended Tier:** Mid
- **Read First:**
  - `crates/s2-cli/src/mcp.rs` (1,400 lines)
  - `crates/s2-web/src/routes/mod.rs` (MCP section, lines 1–500)
  - `crates/s2-engine/src/lib.rs` (exports)
- **Allowed to Edit / Create:**
  - New module `crates/s2-engine/src/mcp.rs` + `pub mod mcp;` in `crates/s2-engine/src/lib.rs`
  - `crates/s2-cli/src/mcp.rs` (shrink to thin stdio framing wrapper + stdio-specific transport tests)
  - `crates/s2-web/src/routes/mod.rs` (shrink HTTP MCP handler to thin Axum wrapper calling `s2_engine::mcp`)
  - `crates/s2-web/src/tests.rs` (only if imports/helpers move; keep all existing HTTP MCP test assertions passing!)
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, `s2-web/ui/*`, MCP tool names (`s2_discover`, `s2_exec`) or JSON-RPC 2.0 wire behavior.
- **Concrete Deliverables:**
  1. Extract ONE canonical MCP JSON-RPC 2.0 dispatcher into `crates/s2-engine/src/mcp.rs`:
     - `McpSafetyState` (`read_only_clamp`, `effective_read_only`), `handle_mcp_jsonrpc(engine: &S2Engine, safety: McpSafetyState, caller_ring: TrustRing, raw: &str) -> Option<Value>`.
     - Always binds `let engine = &engine.for_caller(caller_ring, safety.effective_read_only);` at the top of dispatch so **both** stdio and HTTP MCP inherit caller-ring permits, `wire_domains`, `wire_tool`, policy checks, read-only/lock guards, and watch redirect guidance identically.
  2. Shrink `crates/s2-cli/src/mcp.rs` to only `McpOptions` + newline-delimited `stdin`/`stdout` framing calling `s2_engine::mcp::handle_mcp_jsonrpc` (target: cut >800 lines from `s2-cli/src/mcp.rs`!).
  3. Shrink `crates/s2-web/src/routes/mod.rs` MCP logic to just Axum request extraction + caller-ring resolution + `spawn_blocking` calling `s2_engine::mcp::handle_mcp_jsonrpc` (target: cut >350 lines from `routes/mod.rs`!).
  4. Move shared protocol tests into `s2-engine/src/mcp.rs` while keeping stdio transport tests in `s2-cli` and HTTP/LAN caller tests in `s2-web`.
- **Required Tests:** All existing stdio MCP tests (`s2-cli`) and HTTP/LAN MCP tests (`s2-web`) pass unmodified, plus `stdio_and_http_mcp_share_identical_tools_list_and_discover_payloads`.
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine -p s2-cli -p s2-web -- --test-threads=1
  cargo check -p s2-engine --no-default-features
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Net deletion of >= 400 lines across `s2-engine` + `s2-cli` + `s2-web`, zero duplicate MCP JSON-RPC handlers remaining, `--no-default-features` clean, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `GA-5` · Unify `s2-web` Wire Serialization on `linqr_codec::WireFormat::write`
- **Wave:** WA · **Depends On:** None · **Recommended Tier:** Small
- **Read First:**
  - `crates/s2-web/src/routes/query.rs` (lines 70–170)
  - `crates/s2-web/src/routes/watch.rs` (lines 180–315)
  - `crates/s2-engine/src/codec.rs` (`encode_rows_for`)
  - `..\LinqR\adapters\linqr-codec\src\format.rs` (`WireFormat::write`)
- **Allowed to Edit / Create:**
  - `crates/s2-web/src/routes/query.rs`
  - `crates/s2-web/src/routes/watch.rs`
  - `crates/s2-engine/src/codec.rs` (if simplifying `encode_rows_for` or removing dead encoder wrappers)
- **Do NOT Touch:** `../LinqR`, Protobuf binary row/frame encoding (`protobuf::encode_protobuf_row`) or raw image CBOR maps (`encode_cbor_map_with_bytes`) where binary media payloads require major-type-2 byte strings, v1 JSON envelope shapes.
- **Concrete Deliverables:**
  1. In `routes/query.rs`, convert `S2Response::{QueryResult, QueryPage, ScalarCount, ScalarExists}` cleanly into `linqr_wire::WireResponse` (`Rows`, `Page`, `Count`, `Exists`) and serialize via `WireFormat::write(&wire_resp, &mut bytes)` for `Ndjson`, `Cbor`, `CborSeq`, and `Sse`—deleting duplicated manual `cbor::encode_cbor_value` and manual NDJSON `\n` branching for those variants.
  2. Check `encode_rows_for` in `s2-engine`: keep it strictly for schema-driven `Protobuf` / `ProtoSchema` (and remove any duplicated CBOR/NDJSON loops that `WireFormat::write` already handles).
  3. Preserve every existing HTTP binary wire test (`domain_binary_wire_outputs_cbor_and_protobuf_work`, `page_formats_preserve_continuation_and_v1_json_envelope`, `watch_binary_cbor_seq_and_protobuf_streams_work`) 100% green.
- **Required Tests:** All existing `s2-web` wire format tests + `scalar_count_and_exists_use_unified_wire_format_write` (covering CBOR and NDJSON).
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine -p s2-web -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Net line reduction in `routes/query.rs` / `codec.rs`, zero manual CBOR/NDJSON duplication for typed `WireResponse` variants, all tests green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

## Wave B — Deep Glue Ablation & Modularization

### `GA-3` · Ablate Redundant Pre-Processor Glue in `linq_parser.rs` & Modularize `linq_parser/`
- **Wave:** WB · **Depends On:** `Gate-A` · **Recommended Tier:** Mid
- **Read First:**
  - `crates/s2-engine/src/linq_parser.rs` (lines 2250–2900 + check where `#[cfg(test)]` starts)
  - `crates/s2-engine/src/codec.rs` (`CodecErgonomics`)
  - `..\LinqR\adapters\linqr-codec\README.md` (Supported syntax + Opt-in text conventions)
- **Allowed to Edit / Create:**
  - Replace `crates/s2-engine/src/linq_parser.rs` with a clean submodule directory `crates/s2-engine/src/linq_parser/`:
    - `mod.rs` (public types & command dispatch)
    - `shell_sugar.rs` (minimal S²-only shell shim before `s2_codec()`)
    - `watch_parse.rs` (watch/spectrum/display/console/pipeline command parsers)
    - `tests.rs` (existing parser tests, zero dropped coverage)
  - `crates/s2-engine/src/codec.rs` (only if registering any missing canonical alias cleanly on `s2_codec()`)
- **Do NOT Touch:** `../LinqR`, any documented CLI/Shell-Native LINQ syntax behavior (all existing parser tests MUST pass unmodified!).
- **Concrete Deliverables:**
  1. Ablate every branch in `prepare_s2_query_string`, `normalize_where_slice`, `map_word_op`, and `split_inline_op_str` that `linqr-codec` + `CodecErgonomics` ALREADY handles identically:
     - Delete redundant mappings for `=`, `==`, `eq`, `!=`, `<>`, `ne`, `>`, `gt`, `>=`, `ge`, `gte`, `<`, `lt`, `<=`, `le`, `lte`, `contains`, `~`, `like`, `icontains`, `ilike`, `ieq`, `starts_with`, `ends_with`, `istarts_with`, `iends_with`, `is_null`, `is_not_null`, `is null`, `is not null`, `in`.
     - Delete manual inline `field=val` splitting where `linqr-codec` handles inline operators directly.
     - Keep ONLY genuine S² shell sugar not in `linqr-codec`: `&&`/`||`/`!`, PowerShell flags (`-eq`, `-ne`, `-gt`, `-ge`, `-lt`, `-le`), `has`/`isnot`/`isnull`/`isnotnull`/`startswith`/`endswith`/`istartswith`/`iendswith`, bare boolean column shorthand (`crashed` → `crashed=true`), unparenthesized `having`/`without` parenthesization, `ascending`/`descending`, and space-separated KV host clauses.
  2. Split the 4,223-line monolith cleanly into `linq_parser/{mod,shell_sugar,watch_parse,tests}.rs`, keeping `shell_sugar.rs` minimal and easy to audit.
- **Required Tests:** 100% of existing `linq_parser` and workspace tests pass with zero regressions; record exact before/after LOC of `linq_parser` production code (excluding tests) in `LEDGER.md`.
- **Verification Commands:**
  ```powershell
  cargo test --workspace -- --test-threads=1
  cargo check -p s2-engine --no-default-features
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Significant net reduction in parser production LOC, zero redundant operator/inline-op rewrites, modular `linq_parser/` directory, all tests green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `GA-4` · Unify All Typed Tier-0 Watches onto Shared `Router<T>` + Ablate Manual `select` Slicing + Modularize `watch/`
- **Wave:** WB · **Depends On:** `Gate-A` · **Recommended Tier:** Mid
- **Read First:**
  - `crates/s2-engine/src/watch.rs` (`prepare_inventory`, `fetch_namespace_watch_tick`, `project_spectrum_frame`, `serialize_display_packet`, `SharedHub`)
  - `crates/s2-engine/src/codec.rs` (all typed Tier-0 entities)
- **Allowed to Edit / Create:**
  - Replace `crates/s2-engine/src/watch.rs` with focused submodules `crates/s2-engine/src/watch/`:
    - `mod.rs` (public `WatchSpec`, targets, top-level `stream_watch` dispatch)
    - `inventory.rs` (shared `Router<T>` hub, `inventory_reader`, all typed domain + Tier-0 collection inventory watchers)
    - `events.rs` (`stream_system_events`, `EventViews`)
    - `media.rs` (gated `#[cfg(feature = "media")]`: spectrum, display, console watches)
    - `tests.rs` (all watch tests)
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, 0% idle load teardown guarantee.
- **Concrete Deliverables:**
  1. Wire ALL remaining typed `Queryable` Tier-0 collection namespaces (`system.packages`, `system.power.{telemetry,thermal,batteries,coverage,inhibitors,readiness,history}`, `system.diagnostics`, `system.session.inventory`, `system.package.manager.inventory`, `system.power.wake_on_lan.{inventory,cache}`) into `prepare_inventory` → typed `inventory_reader` + shared `Router<T>`, leaving `fetch_namespace_watch_tick` strictly for non-collection scalar/subtree namespaces (like `system.appearance`).
  2. Delegate scalar `select` projection in `project_spectrum_frame` and `serialize_display_packet` through LinqR `Permit` / `Questions` (merging only non-scalar binary/array extras like `bands`/`channels`/`data_b64` cleanly) instead of hand-rolled scalar JSON map slicing.
  3. Decompose the 2,451-line `watch.rs` cleanly into `watch/{mod,inventory,events,media,tests}.rs` and ensure `--no-default-features` compiles with zero warnings.
- **Required Tests:**
  1. `typed_tier0_namespace_watch_uses_shared_router_and_ring_permit` (e.g., watching `system.power.telemetry` or `system.packages` shares 1 poll across 2 subscribers and respects caller ring).
  2. All existing `watch` and `system_events` tests pass unmodified.
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine watch -- --test-threads=1
  cargo test -p s2-engine --no-default-features -- --test-threads=1
  cargo test --workspace -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** All typed Tier-0 watches use shared `Router<T>` + caller `Permit`, `watch/` modularized cleanly, `--no-default-features` green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `GA-6` · `workload.rs` Declarative Rule Sync, Dead-Code Sweep & Split `s2-cli/{main,render}.rs`
- **Wave:** WB · **Depends On:** `Gate-A` · **Recommended Tier:** Mid
- **Read First:**
  - `crates/s2-spec/src/workload.rs` (2,077 lines — check eligibility/threshold rules)
  - `crates/s2-engine/tests/verify_rules.rs`
  - `crates/s2-cli/src/main.rs` (3,938 lines) and `crates/s2-cli/src/render.rs` (3,810 lines)
- **Allowed to Edit / Create:**
  - `crates/s2-spec/src/workload.rs` (or `crates/s2-spec/src/workload/` submodules)
  - `crates/s2-engine/tests/verify_rules.rs` (add formal proofs for synced workload eligibility rules)
  - `crates/s2-cli/src/main.rs` → split into focused submodules (`args.rs`, `exec.rs`, `watch_cli.rs`, `serve_cli.rs`, `history_cli.rs`)
  - `crates/s2-cli/src/render.rs` → split into `render/{mod,tables,domains,namespaces,tests}.rs`
  - Remove dead `#[allow(dead_code)]` items and unused helpers across `crates/` where safe (never breaking `#[cfg(unix)]`/`#[cfg(windows)]`/`#[cfg(target_os = "freebsd")]` cross-OS targets!).
- **Do NOT Touch:** `../LinqR`, CLI flags/output formatting behavior, OS adapter platform logic.
- **Concrete Deliverables:**
  1. Lift core suitability/headroom threshold predicates in `workload.rs` into composable LinqR `Rule<T>` checks and prove key invariants (`is_disjoint`, `implies`) in `crates/s2-engine/tests/verify_rules.rs` while keeping `WorkloadRecommendationReport` JSON output 100% identical.
  2. Split `s2-cli/src/main.rs` (target `< 800` lines) and `s2-cli/src/render.rs` (target `< 600` lines in `mod.rs`) into clean submodules.
  3. Audit and ablate dead code / unused helpers / stale `#[allow(dead_code)]` attributes across the workspace (verifying all 3 OS targets via `build-release.ps1 -Check` so cross-OS code is never mistakenly removed!).
- **Required Tests:** All existing `s2-cli`, `s2-spec`, `verify_rules`, and workspace tests pass + new workload rule proof in `verify_rules.rs`.
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine --test verify_rules
  cargo test --workspace -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  .\scripts\build-release.ps1 -Check
  ```
- **Exit Criteria:** Cleaner `workload` rules with formal proofs, modular `s2-cli`, dead code pruned safely across all 3 OS targets, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

## Wave C — Greenfield Release Readiness

### `GA-7` · Standalone `Cargo.toml` (Cut `../LinqR` Lock-In) + GitHub Actions CI & 3-OS Release Workflows
- **Wave:** WC · **Depends On:** `Gate-B` · **Recommended Tier:** Small
- **Read First:**
  - `Cargo.toml`
  - `scripts/build-release.ps1`
  - `.github/`
- **Allowed to Edit / Create:**
  - `Cargo.toml` (replace `path = "../LinqR/..."` with `git = "https://github.com/sylin-org/LinqR", rev = "147a5e4"` for all 6 LinqR crates: `linqr`, `linqr-wire`, `linqr-stream`, `linqr-codec`, `linqr-tracing`, `linqr-fs`, `linqr-sqlite`)
  - `Cargo.lock` (regenerated cleanly)
  - `.cargo/config.toml.example` (documented local `[patch."https://github.com/sylin-org/LinqR"]` override for sibling co-development without modifying `Cargo.toml`!)
  - `.github/workflows/ci.yml` (runs serial workspace tests, `--no-default-features`, `--features history`, `verify_rules`, strict Clippy `-D warnings`, and Linux musl + FreeBSD cross-checks)
  - `.github/workflows/release.yml` (tagged release build producing Windows x86_64, Linux x86_64 musl, FreeBSD x86_64 binaries + `SHA256SUMS.txt`)
- **Do NOT Touch:** `../LinqR`, Rust source logic.
- **Concrete Deliverables:**
  1. Pin all LinqR workspace dependencies in `Cargo.toml` to `git = "https://github.com/sylin-org/LinqR", rev = "147a5e4"` so anyone cloning `sylin-org/s2` standalone builds out of the box with `cargo build` / `cargo test`.
  2. Provide `.cargo/config.toml.example` showing the exact `[patch."https://github.com/sylin-org/LinqR"]` block for local monorepo co-development (and add `.cargo/config.toml` to `.gitignore` if appropriate so local path overrides are never accidentally committed).
  3. Author clean, minimal `.github/workflows/ci.yml` and `.github/workflows/release.yml`.
- **Required Tests:** Verify full workspace tests, `--no-default-features`, `--features history`, strict Clippy, and `.\scripts\build-release.ps1 -Check` build and pass directly from the pinned Git dependency (confirming zero reliance on `../LinqR`!).
- **Verification Commands:**
  ```powershell
  cargo test --workspace -- --test-threads=1
  cargo test -p s2-engine --no-default-features -- --test-threads=1
  cargo test -p s2-engine --features history history -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  .\scripts\build-release.ps1 -Check
  ```
- **Exit Criteria:** S² builds and passes all checks standalone from pinned Git `LinqR @ 147a5e4`, CI/Release workflows valid YAML, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `GA-8` · Greenfield Release Docs Sync & Net-LOC Scorecard
- **Wave:** WC · **Depends On:** `GA-7` · **Recommended Tier:** Small
- **Read First:**
  - `README.md`, `CONTRIBUTING.md`, `CONTINUATION.md`, `docs/HOWTO.md`, `docs/CODEC.md`
  - `docs/epics/s2-greenfield-ablation/LEDGER.md`
- **Allowed to Edit / Create:**
  - `README.md`, `CONTRIBUTING.md`, `CONTINUATION.md`, `docs/HOWTO.md`, `docs/CODEC.md`
  - `docs/epics/s2-greenfield-ablation/LEDGER.md`
- **Do NOT Touch:** Any `.rs` source files or `Cargo.toml`.
- **Concrete Deliverables:**
  1. Update build/contributing instructions to reflect standalone `cargo build` (zero manual `../LinqR` clone required!) plus optional `.cargo/config.toml.example` local patch workflow for LinqR co-development.
  2. Document the unified `s2-engine::mcp` architecture, full 32-entity `describe_tool` parity, typed Tier-0 shared `Router<T>` watches, and CI/Release workflows.
  3. Verify zero `/api/this` or `/api/exec` strings remain anywhere in public docs or `crates/`, zero broken relative markdown links, and zero PII/AI filler.
- **Verification Commands:**
  ```powershell
  Select-String -Path README.md,CONTRIBUTING.md,SECURITY.md,CONTINUATION.md,docs\*.md -Pattern "/api/this|/api/exec"
  ```
- **Exit Criteria:** Clean, accurate, humanized release docs with zero stale route references, `LEDGER.md` updated to `NEEDS_REVIEW`.
