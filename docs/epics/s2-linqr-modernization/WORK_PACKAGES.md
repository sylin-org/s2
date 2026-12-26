# S² ↔ LinqR Modernization — Work Package Specifications

Each Work Package (`WP-*`) below is self-contained for a worker agent. Always check `LEDGER.md` first to confirm the WP is `READY` and claim it (`IN_PROGRESS`) before editing any file.

---

## Wave 0 — Modular Foundation (Zero Behavior Change)

### `WP-0.1` · Decompose `s2-engine/src/lib.rs`
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W0 · **Depends On:** None · **Parallel Safe With:** `WP-0.2`
- **Recommended Model Tier:** Small / Cheap (pure mechanical refactor)
- **Read First:**
  - `crates/s2-engine/src/lib.rs` (module layout, public `pub use` re-exports, `S2Engine` impl blocks, `#[cfg(test)] mod tests`)
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/lib.rs`
  - New internal submodules under `crates/s2-engine/src/`: `query_exec.rs`, `fleet_exec.rs`, `namespace_exec.rs`, `doctor_exec.rs`, `workload_exec.rs`
  - Move unit test blocks into `crates/s2-engine/src/engine_tests/` (or `tests.rs` submodules) wired with `#[cfg(test)]`
- **Do NOT Touch:** Any behavior, error text, public types/signatures, `s2-spec`, `s2-web`, `s2-cli`, `../LinqR`.
- **Concrete Deliverables:**
  1. Keep `crates/s2-engine/src/lib.rs` focused on crate declarations, `pub use` re-exports, `S2Engine` struct definition, and top-level dispatch (target `< 1,500` lines).
  2. Split `S2Engine` execution helpers cleanly across `query_exec.rs` (`finish_wire_query`, `finish_typed_wire_query`, `ask_rows`, `nested_keys`, domain query execution), `fleet_exec.rs` (`execute_fleet_with_scope` + fleet merge helpers), `namespace_exec.rs`, `doctor_exec.rs`, and `workload_exec.rs`.
  3. Preserve every existing public symbol and every existing test unmodified in assertions.
- **Required Tests:** All existing `s2-engine` unit and integration tests must pass with identical counts and zero behavior diff.
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine -- --test-threads=1
  cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings
  cargo check --workspace --all-targets
  ```
- **Exit Criteria:** `lib.rs` cleanly decomposed, zero warnings, zero behavioral edits, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-0.2` · Decompose `s2-web/src/lib.rs`
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W0 · **Depends On:** None · **Parallel Safe With:** `WP-0.1`
- **Recommended Model Tier:** Small / Cheap (pure mechanical refactor)
- **Read First:**
  - `crates/s2-web/src/lib.rs` (router assembly, auth/ring/Host checks, route handlers, SSE helpers, UI asset serving, tests)
- **Allowed to Edit / Create:**
  - `crates/s2-web/src/lib.rs`
  - New internal submodules under `crates/s2-web/src/`: `auth.rs`, `sse.rs`, `console_ui.rs`, `routes/mod.rs`, `routes/query.rs`, `routes/watch.rs`, `routes/media.rs`, `routes/fleet.rs`, `routes/meta.rs`
  - `#[cfg(test)]` test submodules if moving tests out of `lib.rs`
- **Do NOT Touch:** Route URLs, HTTP status codes, Host/CSRF/ring validation logic, `crates/s2-web/ui/*`, `s2-engine`, `../LinqR`.
- **Concrete Deliverables:**
  1. Keep `crates/s2-web/src/lib.rs` as public API exports, `AppState`, and Axum `Router` wiring (target `< 1,200` lines).
  2. Group auth/Host/ring checks in `auth.rs`, SSE stream framing in `sse.rs`, embedded UI asset serving in `console_ui.rs`, and handlers under `routes/`.
  3. Preserve all public exports and every existing `s2-web` test assertion.
- **Required Tests:** All existing `s2-web` tests pass unmodified.
- **Verification Commands:**
  ```powershell
  cargo test -p s2-web -- --test-threads=1
  cargo clippy -p s2-web --all-targets --no-deps -- -D warnings
  cargo check --workspace --all-targets
  ```
- **Exit Criteria:** `s2-web/src/lib.rs` cleanly decomposed, zero warnings, zero behavioral edits, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

## Wave 1 — Ring-Aware Permits, Full `WireQuery` & Zero-Leak Tracing

### `WP-1.1` · Ring-Derived `Permit<T>` + `Guard` / `Veil` Matrix
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W1 · **Depends On:** `Gate-0` · **Parallel Safe With:** `WP-1.3`, `WP-1.4`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `crates/s2-spec/src/policy.rs` (`TrustRing`, `CapabilityPolicy`)
  - `crates/s2-engine/src/query_exec.rs` (`ask_rows`, `finish_wire_query`)
  - `crates/s2-engine/src/watch.rs` (search for `Permit::unrestricted`)
  - `..\LinqR\adapters\linqr-wire\README.md` (section: Column grants and veiling)
- **Allowed to Edit / Create:**
  - New file `crates/s2-engine/src/permits.rs`
  - `crates/s2-engine/src/lib.rs` (wire module + caller-ring entrypoint where needed)
  - `crates/s2-engine/src/query_exec.rs`
  - `crates/s2-engine/src/watch.rs`
  - `crates/s2-web/src/routes/query.rs` and `crates/s2-web/src/routes/watch.rs` (pass resolved `caller_ring` into engine execution)
- **Do NOT Touch:** `~/.s2/policy.json` serialization format, `../LinqR`, media pipelines.
- **Concrete Deliverables:**
  1. Implement `crates/s2-engine/src/permits.rs` exposing a single authoritative `permit_for_ring<T: Queryable>(domain: CanonicalDomain, caller_ring: TrustRing, policy: &CapabilityPolicy) -> Permit<T>` using LinqR's `Guard` + `Veil` / `Deny` column grants.
  2. Enforce clear ring column tiers:
     - `TrustRing::Local`: unrestricted visibility.
     - `TrustRing::Mesh`: veil host-local sensitive file/identity metadata where appropriate (`policy_path`, etc.) while keeping operational telemetry intact.
     - `TrustRing::Lan`: veil or deny sensitive host identifiers/paths (`ProcessRecord.exe_path`, `ServiceRecord.account`, `ServiceRecord.binary_path`, `DeviceRecord.native_instance_id`, plus any sensitive socket/path fields).
     - `TrustRing::Off`: deny all rows/columns.
  3. Replace `Permit::<T>::unrestricted()` in `query_exec.rs` and `watch.rs` with `permit_for_ring(...)`. Default CLI local execution passes `TrustRing::Local`; HTTP/fleet passes the authenticated caller ring.
- **Required Tests:**
  1. `lan_ring_veils_sensitive_process_and_service_fields`: verifies `Local` sees `exe_path`/`account`/`binary_path` while `Lan` receives veiled/omitted output.
  2. `lan_ring_cannot_probe_denied_column_via_where`: verifies filtering on a denied column returns an error rather than acting as a boolean side-channel oracle.
  3. `off_ring_denies_query`: verifies `TrustRing::Off` yields zero rows or explicit denial.
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine permits -- --test-threads=1
  cargo test --workspace -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Zero remaining `Permit::unrestricted()` calls on user-facing query/watch paths, all 3 new tests + full workspace passing, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-1.2` · Permit-Driven `s2 describe` & MCP `describe_tool` Schemas
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W1 · **Depends On:** `WP-1.1` · **Parallel Safe With:** `WP-1.3`, `WP-1.4`
- **Recommended Model Tier:** Small / Cheap
- **Read First:**
  - `crates/s2-engine/src/permits.rs` (from `WP-1.1`)
  - `crates/s2-engine/src/codec.rs`
  - `crates/s2-cli/src/mcp.rs`
  - `..\LinqR\adapters\linqr-wire\src\lib.rs` (`Questions::describe_tool`)
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/codec.rs`
  - `crates/s2-engine/src/query_exec.rs` (or `describe` builder module)
  - `crates/s2-cli/src/mcp.rs`
  - `crates/s2-web/src/routes/meta.rs` (if serving `/mcp` or schema metadata)
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`.
- **Concrete Deliverables:**
  1. Expose a ring-aware helper generating LinqR `describe_tool` JSON schemas from `permit_for_ring(...).answers(DEFAULT_WIRE_LIMITS)`.
  2. Filter `s2 describe <domain>` field listings using the caller ring's `Permit` so denied columns never appear in discovery output for lower rings.
  3. Wire `describe_tool` metadata into MCP `tools/list` / domain discovery so MCP clients see accurate allowed fields and `read_only` posture.
- **Required Tests:**
  1. `describe_omits_denied_fields_for_lan_ring`
  2. `mcp_tools_list_reflects_permit_and_read_only`
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine -p s2-cli -p s2-web -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Ring-filtered discovery verified in `describe` and MCP, tests & Clippy green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-1.3` · Unlock `group_by`, `aggregate`, `per_group` & Cursor Pagination (`WireResponse::Page`)
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W1 · **Depends On:** `Gate-0` · **Parallel Safe With:** `WP-1.1`, `WP-1.2`, `WP-1.4`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `crates/s2-engine/src/query_exec.rs` (`finish_typed_wire_query`, `WireResponse::Page(_)`)
  - `crates/s2-engine/src/codec.rs`
  - `crates/s2-cli/src/render.rs`
  - `..\LinqR\adapters\linqr-wire\src\lib.rs` (`WireResponse`, `WireSeekPage`, `WireFormat::write`)
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/query_exec.rs`
  - `crates/s2-engine/src/lib.rs` (only `S2Response` enum variant addition if needed — remember the `#[serde(tag = "kind")]` rule: NEVER name any flattened field `"kind"`!)
  - `crates/s2-engine/src/codec.rs`
  - `crates/s2-engine/src/linq_parser.rs` (only if `groupby`/`aggregate`/`per_group`/`page`/`cursor` tokens need pass-through)
  - `crates/s2-cli/src/render.rs`
  - `crates/s2-web/src/routes/query.rs`
- **Do NOT Touch:** `FleetOrderScope::Global` group-by restriction (that waits for `WP-3.4`), `../LinqR`, `s2-adapter-*`.
- **Concrete Deliverables:**
  1. Replace the `WireResponse::Page(_)` rejection in `finish_typed_wire_query` with a proper paged `S2Response` payload carrying `rows`, `next_cursor: Option<String>`, `has_more: bool`, `domain`, and `applied_wire_query`.
  2. Support `group_by`, `aggregate` (`count`, `sum`, `avg`, `min`, `max`), `per_group` (Top-K per group), `page`, and `cursor` end-to-end across CLI, HTTP `/api/v1/s2`, and MCP.
  3. Adopt `WireFormat::write(&WireResponse, sink)` for structured wire serialization (`json`, `ndjson`, `cbor`, `cbor-seq`, `sse`) where it replaces hand-rolled framing without breaking existing v1 contracts.
- **Required Tests:**
  1. `query_group_by_and_aggregate_on_processes`
  2. `query_per_group_top_k_on_processes`
  3. `cursor_pagination_walks_all_rows_without_duplicates`
  4. `paged_response_serializes_without_serde_kind_collision`
- **Verification Commands:**
  ```powershell
  cargo test --workspace -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Full group/aggregate/Top-K/cursor flow works cleanly on CLI + HTTP + MCP, all tests & Clippy green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-1.4` · Wire `linqr-tracing` (`TracingMonitor`)
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W1 · **Depends On:** `Gate-0` · **Parallel Safe With:** `WP-1.1`, `WP-1.2`, `WP-1.3`
- **Recommended Model Tier:** Small / Cheap
- **Read First:**
  - `Cargo.toml` and `crates/s2-engine/Cargo.toml`
  - `crates/s2-engine/src/query_exec.rs`
  - `..\LinqR\adapters\linqr-tracing\src\lib.rs`
- **Allowed to Edit / Create:**
  - `Cargo.toml` (add workspace dep `linqr-tracing = { path = "../LinqR/adapters/linqr-tracing" }`)
  - `crates/s2-engine/Cargo.toml`
  - `crates/s2-engine/src/query_exec.rs` (attach `TracingMonitor` to query execution)
  - `crates/s2-engine/src/lib.rs` (export or configure monitor hook if needed)
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, `s2-web/ui/*`.
- **Concrete Deliverables:**
  1. Wire `linqr_tracing::TracingMonitor` into `ask_rows` / `S2Engine` query execution so every query emits structured `tracing` telemetry (`domain`, microsecond timings, row counts, status/error kind).
  2. Guarantee zero row payload or veiled-value leakage into tracing fields.
- **Required Tests:**
  1. `tracing_monitor_records_timing_and_never_logs_row_payloads` (install a test tracing subscriber capturing all formatted fields, run a query over a fixture row containing a unique sentinel string `"SENTINEL_SECRET_9941"`, assert the timing/domain span WAS emitted and `"SENTINEL_SECRET_9941"` NEVER appears in captured output).
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine tracing -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** `TracingMonitor` active with zero-leak regression test green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

## Wave 2 — Reactive Engine, Sliding Windows, `linqr-fs` & Schema Modernization

### `WP-2.1` · Shared `Router<T>` & Projection-Aware Silent Edits in `watch.rs`
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W2 · **Depends On:** `Gate-1` · **Parallel Safe With:** `WP-2.2`, `WP-2.3`, `WP-2.4`, `WP-2.5`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `crates/s2-engine/src/watch.rs`
  - `..\LinqR\adapters\linqr-wire\src\lib.rs` (`KeyedSelection`, `subscribe`)
  - `..\LinqR\docs\wiki\From-five-numbers-to-a-live-monitor.md`
  - `..\LinqR\examples\artifact_watch\README.md`
- **Allowed to Edit / Create:**
  - `Cargo.toml` (enable `features = ["router"]` on `linqr-wire`)
  - `crates/s2-engine/src/watch.rs`
  - `crates/s2-engine/src/lib.rs` (if holding a lazy hub handle on `S2Engine`)
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, `s2-spec`.
- **Concrete Deliverables:**
  1. Introduce a demand-activated shared `Router<T>` hub for high-fanout watched domains (`services`, `processes`, `sockets`, `system.events`) where subscribers register via `selection.subscribe(&mut router)` and receive changes via `router.route_cdc(before, after)` + `KeyedSelection::change(before, after)`.
  2. Preserve 0% idle load: spawn the backing sampling task only when subscriber count transitions `0 -> 1`, and terminate it immediately on `1 -> 0`.
  3. Ensure projection-aware suppression: editing an unselected or veiled column advances revision without emitting events to subscribers who cannot see that column.
- **Required Tests:**
  1. `shared_router_fans_out_single_poll_to_multiple_subscribers` (verify adapter poll count == 1 per tick across 3 concurrent subscribers).
  2. `editing_unselected_or_veiled_field_is_silent_for_subscriber`
  3. `dropping_last_subscriber_stops_backing_sampler` (0% idle load proof).
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine watch -- --test-threads=1
  cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Shared routing active, 0% idle load verified, all tests green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-2.2` · Sliding-Window Temporal Watches (`Feed::window` + `TimedInput`)
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W2 · **Depends On:** `Gate-1` · **Parallel Safe With:** `WP-2.1`, `WP-2.3`, `WP-2.4`, `WP-2.5`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `crates/s2-engine/src/transitions.rs`
  - `crates/s2-engine/src/watch.rs`
  - `..\LinqR\adapters\linqr-stream\src\lib.rs` (`Feed::window`, `TimedInput::arrival`, `TimedInput::tick`)
  - `..\LinqR\docs\adr\0059-explicit-time-sliding-windows-and-replay.md`
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/transitions.rs`
  - `crates/s2-engine/src/watch.rs`
  - `crates/s2-engine/src/linq_parser.rs` (parse `window <dur>` / sustained `for <dur>` clauses if not yet parsed)
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`.
- **Concrete Deliverables:**
  1. Implement bounded sliding-window evaluation over transition/metric arrivals using `linqr_stream::Feed::window(Duration, cap)` driven by explicit `TimedInput::arrival` and `TimedInput::tick`.
  2. Support two temporal monitor patterns:
     - **Rate/flapping count:** e.g., ≥ N matching events within window `D` (e.g., service restarts in 10m).
     - **Sustained condition / debounce:** condition remains true across window `D` without clearing before firing.
  3. Enforce a hard memory cap (`cap`) so adversarial event bursts never grow unbounded.
- **Required Tests:**
  1. `flapping_window_triggers_on_third_restart_and_expires_after_window` (deterministic `Feed::replay` + `TimedInput::tick`, zero `sleep`).
  2. `sustained_threshold_cancels_when_metric_recovers_before_deadline` (deterministic `TimedInput`).
  3. `window_enforces_bounded_capacity`
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine window -- --test-threads=1
  cargo test -p s2-engine transitions -- --test-threads=1
  cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Deterministic temporal watches working with zero wall-clock sleeps in tests, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-2.3` · Replace Manual File Polling with `linqr-fs`
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W2 · **Depends On:** `Gate-1` · **Parallel Safe With:** `WP-2.1`, `WP-2.2`, `WP-2.4`, `WP-2.5`
- **Recommended Model Tier:** Small / Cheap
- **Read First:**
  - `crates/s2-engine/src/pipeline.rs` (search for `FILE_IMAGE_POLL_INTERVAL` and `stream_file_image_raw`)
  - `crates/s2-engine/src/codec.rs` (`current_policy_epoch` / epoch bump helper)
  - `crates/s2-web/src/auth.rs` (from `WP-0.2`, policy loading)
  - `..\LinqR\adapters\linqr-fs\src\lib.rs`
- **Allowed to Edit / Create:**
  - `Cargo.toml` (add `linqr-fs = { path = "../LinqR/adapters/linqr-fs" }`)
  - `crates/s2-engine/Cargo.toml`, `crates/s2-web/Cargo.toml`
  - `crates/s2-engine/src/pipeline.rs`
  - `crates/s2-web/src/auth.rs` / `crates/s2-web/src/lib.rs`
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, `s2-spec`.
- **Concrete Deliverables:**
  1. Replace fixed-interval polling in `stream_file_image_raw` with OS-native `linqr-fs` change notifications (falling back cleanly only if an OS watcher fails to attach, and tearing down immediately on stream drop).
  2. Add opt-in `~/.s2/policy.json` hot-reload in `s2-web` server mode using `linqr-fs`: valid JSON edits atomically swap the active `CapabilityPolicy` and increment `policy_epoch`; malformed edits log a warning and keep the last-known-good policy untouched.
- **Required Tests:**
  1. `policy_file_edit_hot_reloads_and_bumps_policy_epoch`
  2. `malformed_policy_file_edit_preserves_last_good_policy`
  3. `file_image_stream_reacts_to_file_write_and_stops_on_drop`
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine -p s2-web -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** `linqr-fs` integrated cleanly with 0% idle load when unwatched, tests green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-2.4` · Schema Modernization (`Vec<T>`, `Duration`, `#[linqr(transparent)]`)
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W2 · **Depends On:** `Gate-1` · **Parallel Safe With:** `WP-2.1`, `WP-2.2`, `WP-2.3`, `WP-2.5`
- **Recommended Model Tier:** Small / Cheap
- **Read First:**
  - `crates/s2-spec/src/domains.rs` (`MachineCard`, `caps`, `storage_buses`, duration fields)
  - `crates/s2-spec/src/schema.rs`
  - `..\LinqR\docs\QUICKSHEET.md` (array `Vec<T>`, `Duration`, `#[linqr(transparent)]`)
- **Allowed to Edit / Create:**
  - `crates/s2-spec/src/domains.rs`, `crates/s2-spec/src/schema.rs`, `crates/s2-spec/src/lib.rs`
  - Call sites constructing `MachineCard` / updated structs in `s2-engine`, `s2-fleet`, `s2-cli`, `s2-web`, `s2-adapter-*`
- **Do NOT Touch:** `../LinqR`, unrelated domain JSON field names (keep v1 wire compatibility intact; provide serde compatibility where clients parse existing JSON).
- **Concrete Deliverables:**
  1. Migrate `MachineCard.caps` and `MachineCard.storage_buses` from comma-joined `String` to native LinqR `Vec<String>` array columns so `caps.contains("dxgi_vram")` and `len()` work with exact element semantics.
  2. Introduce `#[linqr(transparent)]` newtypes where they eliminate unit confusion (e.g., `MiB` / `Pid`) if zero-friction with serde/wire, or document any friction in `LEDGER.md`.
  3. Update all adapters, fixture builders, and tests cleanly across all 3 OS adapters.
- **Required Tests:**
  1. `machine_card_caps_array_exact_contains_rejects_partial_substring`
  2. `machine_card_json_round_trip`
- **Verification Commands:**
  ```powershell
  cargo test --workspace -- --test-threads=1
  .\scripts\build-release.ps1 -Check
  ```
- **Exit Criteria:** All 3 OS targets compile with zero warnings, exact array queries pass, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-2.5` · Native Correlated Joins (`with` / `without` / `locally`)
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W2 · **Depends On:** `Gate-1` · **Parallel Safe With:** `WP-2.1`, `WP-2.2`, `WP-2.3`, `WP-2.4`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `crates/s2-engine/src/query_exec.rs` (`nested_keys`, `having` execution)
  - `..\LinqR\docs\QUICKSHEET.md` (`with`, `without`, `locally`)
  - `..\LinqR\docs\SCENARIOS.md` (join / correlated filter examples)
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/query_exec.rs`
  - `crates/s2-engine/src/linq_parser.rs` (if adding optional `without` / negated `having` syntax)
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, `s2-web/ui/*`.
- **Concrete Deliverables:**
  1. Replace manual `nested_keys` + `HashSet<Value>` join loops for `having` sub-collections (`processes having sockets ...`, `services having processes ...`, etc.) with LinqR's native correlated `with` / `without` / `locally((&a, &b), budget)` execution.
  2. Enforce bounded join budgets derived from `DEFAULT_WIRE_LIMITS` and map budget exceedance cleanly to `S2Error::Query`.
  3. Preserve 100% compatibility with all existing `having` queries and tests.
- **Required Tests:**
  1. `having_processes_with_listening_sockets_via_native_join`
  2. `having_without_negated_semi_join`
  3. `join_budget_overflow_returns_clean_query_error`
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** `nested_keys` manual join path removed, all `having` + new tests passing, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

## Wave 3 — LinqR Upstream Dogfooding (Generalize Patterns → Delete S² Glue)

> **Important:** `WP-3.1`, `WP-3.2`, and `WP-3.3` run in **`e:\repo\github\sylin-org\LinqR`**. Follow `LinqR/AGENTS.md` strictly: zero S² concepts, zero `unsafe`, zero added dependencies in `core/linqr`.

### `WP-3.1` · `[LinqR]` Configurable Shell-Ergonomic Profile in `linqr-codec`
- **Repo:** `LinqR` (`e:\repo\github\sylin-org\LinqR`)
- **Wave:** W3 · **Depends On:** `Gate-2` · **Parallel Safe With:** `WP-3.2`, `WP-3.3`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `AGENTS.md` (in `LinqR`)
  - `adapters/linqr-codec/README.md`
  - `adapters/linqr-codec/src/lib.rs`
  - `..\s2\docs\epics\s2-linqr-modernization\LEDGER.md` (check `F-01` and any Wave 1–2 Friction Notes)
- **Allowed to Edit / Create:**
  - Files inside `adapters/linqr-codec/`
  - `adapters/linqr-codec/README.md` (document opt-in ergonomics cleanly)
- **Do NOT Touch:** `core/linqr`, `storage/`, database adapters, `../s2`.
- **Concrete Deliverables:**
  1. Add an opt-in `CodecErgonomics` (or `ShellProfile`) configuration on `CodecBuilder` (default remains strict/unchanged):
     - `case_insensitive_string_ops: bool` (maps `contains`/`startswith`/`endswith` → `icontains`/`istartswith`/`iendswith`),
     - Per-entity column alias map (`HashMap<String, String>` / builder helper),
     - `merge_multiple_where: bool` (`where a = 1 where b = 2` → logical `and`),
     - `normalize_enum_hyphens: bool` (`in-progress` ↔ `in_progress`).
  2. Add native `groupby` / `group_by` and `aggregate` clause parsing in `linqr-codec` (resolving `F-07`) so callers can express grouped queries and aggregates directly without registering host-clause bridges, matching `WireQuery.group_by` and `WireQuery.aggregate` (and respecting column permissions/disallowed-field diagnostics).
  3. Ensure `Codec::encode` continues to emit canonical normalized queries (including `groupby` / `aggregate` round-trips).
- **Required Tests:** Unit tests in `linqr-codec` for each toggle both OFF (strict default) and ON (ergonomic profile), plus `Codec::encode` round-trip tests.
- **Verification Commands (run in `e:\repo\github\sylin-org\LinqR`):**
  ```powershell
  cargo test -p linqr-codec
  cargo clippy -p linqr-codec --all-targets -- -D warnings
  cargo tree -p linqr -e normal
  ```
- **Exit Criteria:** Default strict mode 100% unchanged, new profile tested, zero S² terminology anywhere in LinqR, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-3.2` · `[LinqR]` Epoch-Keyed Bounded Permit/Codec Cache in `linqr-codec`
- **Repo:** `LinqR` (`e:\repo\github\sylin-org\LinqR`)
- **Wave:** W3 · **Depends On:** `Gate-2` · **Parallel Safe With:** `WP-3.1`, `WP-3.3`
- **Recommended Model Tier:** Small / Cheap
- **Read First:**
  - `AGENTS.md` (in `LinqR`)
  - `adapters/linqr-codec/src/lib.rs`
  - Reference only (do not copy S² types): `..\s2\crates\s2-engine\src\codec.rs` (`HotCodecCache`, `HotCodecStats`)
- **Allowed to Edit / Create:**
  - Files inside `adapters/linqr-codec/`
- **Do NOT Touch:** `core/linqr`, `storage/`, `../s2`.
- **Concrete Deliverables:**
  1. Provide a reusable, thread-safe, bounded `CodecCache` (or `HotCodec`) in `linqr-codec` keyed by `(entity, scope_key, epoch, raw_input)` returning `Arc<DecodedQuery>`.
  2. Expose lightweight hit/miss/eviction stats and atomic or explicit epoch invalidation so policy/schema updates never serve stale decoded plans.
- **Required Tests:** Concurrency-safe hit/miss test, capacity eviction bound test, epoch-bump invalidation test, distinct scope isolation test.
- **Verification Commands (run in `e:\repo\github\sylin-org\LinqR`):**
  ```powershell
  cargo test -p linqr-codec
  cargo clippy -p linqr-codec --all-targets -- -D warnings
  ```
- **Exit Criteria:** Clean reusable cache in `linqr-codec`, zero S² leakage, tests & Clippy green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-3.3` · `[LinqR]` Federated `WireResponse` Merge Helper in `linqr-wire`
- **Repo:** `LinqR` (`e:\repo\github\sylin-org\LinqR`)
- **Wave:** W3 · **Depends On:** `Gate-2` · **Parallel Safe With:** `WP-3.1`, `WP-3.2`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `AGENTS.md` (in `LinqR`)
  - `adapters/linqr-wire/src/lib.rs` (`WireQuery`, `WireResponse`, `WireError`)
  - Reference only: `..\s2\crates\s2-engine\src\fleet_exec.rs`
- **Allowed to Edit / Create:**
  - New module `adapters/linqr-wire/src/federated.rs` + export in `adapters/linqr-wire/src/lib.rs`
  - `adapters/linqr-wire/README.md`
- **Do NOT Touch:** `core/linqr`, `storage/`, `../s2`.
- **Concrete Deliverables:**
  1. Implement pure, domain-agnostic `linqr_wire::federated::merge_responses(query: &WireQuery, responses: Vec<WireResponse>) -> Result<WireResponse, WireError>` (and optional `strip_fields` helper for injected sort keys):
     - `Rows`: deterministic multi-way merge respecting `query.order_by` + global `skip` + global `take`.
     - `Count`: checked sum of counts.
     - `Exists`: logical OR.
     - `Summary` / `Groups`: associative merge of `count`, `sum`, `min`, `max` grouped by `query.group_by`; refuse non-associative aggregates (like bare `avg` without count/sum partials) honestly with a clear `WireError`.
- **Required Tests:**
  1. `merge_rows_respects_order_by_skip_take_and_null_ordering`
  2. `merge_count_and_exists`
  3. `merge_groups_combines_count_sum_min_max_across_shards`
  4. `merge_rejects_mismatched_variants_and_non_associative_avg`
- **Verification Commands (run in `e:\repo\github\sylin-org\LinqR`):**
  ```powershell
  cargo test -p linqr-wire
  cargo clippy -p linqr-wire --all-targets -- -D warnings
  ```
- **Exit Criteria:** Pure, well-tested federated merge helper in `linqr-wire`, zero S² concepts, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-3.4` · `[S²]` Adopt Upstream LinqR Primitives, Trim `linq_parser.rs` & Unlock Global Fleet Aggregations
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W3 · **Depends On:** `WP-3.1`, `WP-3.2`, `WP-3.3` · **Parallel Safe With:** None
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `crates/s2-engine/src/codec.rs`
  - `crates/s2-engine/src/linq_parser.rs`
  - `crates/s2-engine/src/fleet_exec.rs`
  - Newly added APIs in `..\LinqR\adapters\linqr-codec` and `..\LinqR\adapters\linqr-wire\src\federated.rs`
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/codec.rs`
  - `crates/s2-engine/src/linq_parser.rs`
  - `crates/s2-engine/src/fleet_exec.rs`
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, `s2-web/ui/*`.
- **Concrete Deliverables:**
  1. Configure `s2_codec()` with `linqr-codec`'s new `CodecErgonomics` and epoch-keyed cache, deleting the duplicated string-op remapping, alias/multi-`where` normalization, and local cache boilerplate from `codec.rs` and `linq_parser.rs` (record before/after line counts in the handoff!).
  2. Replace custom fleet merge logic in `fleet_exec.rs` with `linqr_wire::federated::merge_responses`, removing the restriction that blocked `group_by` and associative `aggregate` in `FleetOrderScope::Global`.
- **Required Tests:**
  1. All existing `linq_parser` and fleet tests pass unmodified.
  2. `fleet_global_group_by_and_aggregate_merges_across_peers`
- **Verification Commands:**
  ```powershell
  cargo test --workspace -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  .\scripts\build-release.ps1 -Check
  ```
- **Exit Criteria:** Net line reduction in `linq_parser.rs` + `codec.rs` + `fleet_exec.rs`, global fleet `group_by` green, 3-OS `-Check` green, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

## Wave 4 — Provable Diagnostics, Lightweight `s2-core` & Opt-In Flight Blackbox

### `WP-4.1` · Declarative `Policy` + `verify` Formal Proofs for Readiness, Doctor & Workload
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W4 · **Depends On:** `Gate-3` · **Parallel Safe With:** `WP-4.2`, `WP-4.3`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `crates/s2-engine/src/conditions.rs`
  - `crates/s2-engine/src/readiness.rs`
  - `crates/s2-engine/src/workload_exec.rs`
  - `..\LinqR\docs\wiki\Test-a-rule.md`
- **Allowed to Edit / Create:**
  - `crates/s2-engine/Cargo.toml` (add `linqr` with `features = ["verify"]` under `[dev-dependencies]`)
  - `crates/s2-engine/src/conditions.rs`, `crates/s2-engine/src/readiness.rs`, `crates/s2-engine/src/workload_exec.rs`
  - New test file `crates/s2-engine/tests/verify_rules.rs`
- **Do NOT Touch:** `../LinqR`, `s2-adapter-*`, external JSON schemas of existing `DoctorReport` / `WorkloadRecommendationReport`.
- **Concrete Deliverables:**
  1. Express core readiness and workload eligibility thresholds as composable LinqR `Rule<T>` / `Policy` definitions while preserving all existing evidence/reason outputs.
  2. Add a dry-run "what-if" eligibility diff helper using `proposed.except(&current)` returning gained and lost candidate host IDs.
  3. Add `tests/verify_rules.rs` using `linqr`'s `verify` feature to formally prove:
     - Blocker/critical rules and ready/pass rules are disjoint (`is_disjoint`).
     - Stricter workload tier rules imply baseline tier rules (`implies`).
     - `is_satisfiable().materialize()` synthesizes valid edge-case witness fixtures for regression tests.
- **Required Tests:** All proofs in `tests/verify_rules.rs` + `what_if_workload_diff_identifies_added_and_dropped_hosts`.
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine --test verify_rules
  cargo test -p s2-engine -- --test-threads=1
  cargo clippy -p s2-engine --all-targets --no-deps -- -D warnings
  ```
- **Exit Criteria:** Formal proofs passing in CI/local tests, what-if diff working, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-4.2` · Feature-Gated `s2-core` Embeddability & `PlatformAdapter` Sub-Trait Split
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W4 · **Depends On:** `Gate-3` · **Parallel Safe With:** `WP-4.1`, `WP-4.3`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `crates/s2-engine/Cargo.toml`
  - `crates/s2-engine/src/adapter.rs`
  - `crates/s2-engine/src/pipeline.rs`
  - `crates/s2-cli/Cargo.toml` and `crates/s2-web/Cargo.toml`
- **Allowed to Edit / Create:**
  - `crates/s2-engine/Cargo.toml`
  - `crates/s2-engine/src/lib.rs`, `crates/s2-engine/src/adapter/` (split `adapter.rs`), `crates/s2-engine/src/pipeline/` (split `pipeline.rs`)
  - Minimal feature-gating `#[cfg(feature = "...")]` annotations in `s2-engine`
- **Do NOT Touch:** Default feature behavior for `s2-cli` and `s2-web`, `../LinqR`.
- **Concrete Deliverables:**
  1. Define Cargo features in `s2-engine/Cargo.toml`: `default = ["media", "fleet"]`, gating `display`, `dsp`, `fmp4`, and `pipeline` behind `media`, and scatter-gather fleet execution behind `fleet`.
  2. Split `adapter.rs` (4.9K lines) and `pipeline.rs` (6.3K lines) into focused submodules.
  3. Ensure `cargo check -p s2-engine --no-default-features` succeeds cleanly for lightweight Rust embedders wanting core typed telemetry + LinqR queries without media pipelines.
- **Required Tests:** Full workspace tests with default features + `--no-default-features` check & unit tests on `s2-engine`.
- **Verification Commands:**
  ```powershell
  cargo check -p s2-engine --no-default-features
  cargo test -p s2-engine --no-default-features -- --test-threads=1
  cargo test --workspace -- --test-threads=1
  .\scripts\build-release.ps1 -Check
  ```
- **Exit Criteria:** Both minimal (`--no-default-features`) and full 3-OS builds compile cleanly with zero warnings, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-4.3` · Opt-In Local Flight Blackbox (`linqr-sqlite`, feature `history`)
- **Repo:** `S²` (`e:\repo\github\sylin-org\s2`)
- **Wave:** W4 · **Depends On:** `Gate-3` · **Parallel Safe With:** `WP-4.1`, `WP-4.2`
- **Recommended Model Tier:** Mid / Reasoning
- **Read First:**
  - `..\LinqR\adapters\linqr-sqlite\src\lib.rs` (or README/examples in `LinqR`)
  - `crates/s2-engine/src/permits.rs` (from `WP-1.1`)
  - `crates/s2-engine/src/query_exec.rs`
- **Allowed to Edit / Create:**
  - `Cargo.toml` (add `linqr-sqlite = { path = "../LinqR/adapters/linqr-sqlite" }`)
  - `crates/s2-engine/Cargo.toml` (optional dep behind feature `history`)
  - New module `crates/s2-engine/src/history.rs` (feature-gated `#[cfg(feature = "history")]`)
  - Wire opt-in CLI/engine dispatch (`history <domain> ...`) behind `#[cfg(feature = "history")]`
- **Do NOT Touch:** Default feature set (must remain disabled by default so zero SQLite/rusqlite overhead unless opted in), `../LinqR`, `s2-adapter-*`.
- **Concrete Deliverables:**
  1. Implement a bounded ring-buffered SQLite history store (`~/.s2/history.db`, never opened/written unless explicitly enabled) recording explicit snapshots, mutation receipts, and transition events.
  2. Call `Dataset::verify()` on open to fail honestly on schema drift.
  3. Execute the **exact same `WireQuery` + `permit_for_ring(...)`** against SQLite rows as against live in-memory `Vec<T>`.
- **Required Tests:**
  1. `sqlite_history_query_matches_live_memory_query_parity` (in-memory SQLite)
  2. `sqlite_history_enforces_ring_buffer_row_cap`
  3. `sqlite_history_enforces_lan_ring_veiling`
- **Verification Commands:**
  ```powershell
  cargo test -p s2-engine --features history history -- --test-threads=1
  cargo clippy -p s2-engine --features history --all-targets --no-deps -- -D warnings
  cargo test --workspace -- --test-threads=1
  ```
- **Exit Criteria:** Live/SQLite query parity + ring-veiling + bounded eviction verified with zero impact when feature is off, `LEDGER.md` updated to `NEEDS_REVIEW`.

---

### `WP-4.4` · Public Documentation Refresh & Production Case Study
- **Repo:** `S²` and `LinqR`
- **Wave:** W4 · **Depends On:** `WP-4.1`, `WP-4.2`, `WP-4.3` · **Parallel Safe With:** None
- **Recommended Model Tier:** Small / Cheap (followed by Coordinator prose/humanizer pass)
- **Read First:**
  - `README.md`, `SECURITY.md`, `docs/HOWTO.md`, `docs/CODEC.md` (in `S²`)
  - `..\LinqR\docs\wiki\From-five-numbers-to-a-live-monitor.md`
- **Allowed to Edit / Create:**
  - Public markdown docs in `S²` (`README.md`, `SECURITY.md`, `docs/HOWTO.md`, `docs/CODEC.md`, `CONTINUATION.md`)
  - New case-study page in `LinqR`: `docs/wiki/Case-study-S2.md` (concise architecture walkthrough showing how S² applies `Permit`, `Router`, `Feed::window`, `linqr-codec`, `linqr-tracing`, `verify`, and `linqr-sqlite`)
- **Do NOT Touch:** Any `.rs` source files or `Cargo.toml`.
- **Concrete Deliverables:**
  1. Document every newly shipped S² feature accurately (ring-veiled `Permit`s, `groupby`/`per_group`/cursor pagination, sliding-window watches, feature-gated `s2-engine`, opt-in `history`).
  2. Keep prose crisp, grounded, and free of AI filler, fake metrics, or broken links.
- **Verification Commands:**
  ```powershell
  # Verify LinqR doc tests still pass
  cargo test --manifest-path ..\LinqR\Cargo.toml -p linqr-doc-tests
  ```
- **Exit Criteria:** Accurate, humanized docs in both repos with verified links, `LEDGER.md` updated to `NEEDS_REVIEW`.
