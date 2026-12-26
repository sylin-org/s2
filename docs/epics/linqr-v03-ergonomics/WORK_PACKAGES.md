# LinqR `v0.3` Dogfooding Ergonomics & S² Adoption — Work Package Specifications

> Read `README.md` for global invariants and `LEDGER.md` for live status before touching any file.
> Every WP lists exact `Read First`, `Allowed to Edit / Create`, `Do NOT Touch`, design contracts, and Verification Commands.

---

# WAVE 1 — `LinqR` Adapter Ergonomics (`E:\repo\github\sylin-org\LinqR`)

> **Global Wave 1 Rule:**
> - All code changes happen inside `E:\repo\github\sylin-org\LinqR` (`dev` @ `147a5e4`).
> - Do **NOT** edit `core/linqr/`, `core/linqr-macros/`, `storage/linqr-store/`, or any `S²` source file (only `LEDGER.md` may be updated in `S²`).
> - Zero S² terminology anywhere in `LinqR` (`TrustRing`, `MachineCard`, `S2Engine`, `CanonicalDomain`, etc.).
> - Keep `#![forbid(unsafe_code)]` intact (zero new `unsafe` anywhere).

---

## `WP-V3.1` — Opt-In Bare-Row Wire Framing (`A-01`)

- **Repo / Lane / Tier:** `LinqR` / Lane A / Small
- **Depends On:** None (`READY`)
- **Read First:**
  - `adapters/linqr-codec/src/wire.rs` (lines 1–160)
  - `adapters/linqr-codec/src/lib.rs`
- **Allowed to Edit / Create:**
  - `adapters/linqr-codec/src/wire.rs`
  - `adapters/linqr-codec/src/lib.rs` (re-export only if needed)
  - `adapters/linqr-codec/tests/*`
- **Do NOT Touch:** `core/`, `storage/`, `adapters/linqr-wire/`, `S²` source files.

### Design Contract
Currently `WireFormat::write(self, answer: &WireResponse, sink)` always writes one tagged answer object (e.g., `{"rows":[...]}`), which matches RPC/page envelopes but forces REST/CLI consumers that serve bare rows (`Json` bare array `[row1, row2]`, `Ndjson` one JSON object per line, `Cbor` bare CBOR array of maps, `CborSeq` one self-delimiting CBOR map per row, `Sse` one `data: <row>\n\n` event per row) to duplicate format switching.

1. Keep `WireFormat::write` **100% unchanged** (default tagged answer framing stays intact).
2. Add an opt-in bare-row framing API on `WireFormat`:
   - `WireFraming` enum (`TaggedAnswer`, `BareRows`) OR `WireFormat::write_rows(self, rows: &[serde_json::Value], sink: impl std::io::Write) -> std::io::Result<()>` + `WireFormat::write_with(self, answer: &WireResponse, framing: WireFraming, sink: impl std::io::Write) -> std::io::Result<()>`.
   - Exact `BareRows` semantics for `WireResponse::Rows(rows)` and `write_rows(rows, sink)`:
     - `Json`: single JSON array `[row0, row1, ...]` (empty slice → `[]`).
     - `Ndjson`: one compact JSON value followed by `\n` per row (empty slice → 0 bytes).
     - `Sse`: one `data: <json>\n\n` frame per row (empty slice → 0 bytes).
     - `Cbor`: single RFC 8949 CBOR array containing all rows (`encode_cbor_value(&Value::Array(...))` or direct CBOR array head + items so zero unnecessary `Value` clone).
     - `CborSeq`: concatenation of self-delimiting RFC 8742 CBOR items, one per row (empty slice → 0 bytes).
     - `Protobuf | ProtoSchema | MultipartMixedReplace`: return `io::ErrorKind::InvalidInput` (same as `write`).
   - When `write_with(answer, WireFraming::BareRows, sink)` receives a non-`Rows` `WireResponse` (`Count`, `Exists`, `Summary`, `Groups`, `Page`), either fall back cleanly to `write(answer, sink)` (for single-document answers like `Page`/`Count`/`Exists`/`Summary`, and for `Groups` decide clearly and document in rustdoc — e.g., `Groups` frames each group object identically to `Rows` or stays tagged; be explicit and consistent in both code and tests! Prefer: `WireResponse::Rows(r)` frames `r` bare, `WireResponse::Groups(g)` frames `g` bare, and scalar/page variants `Count`/`Exists`/`Summary`/`Page` frame identically to `write` because they have no bare-row form).
3. Add thorough unit/integration tests covering 0, 1, and 2+ rows across `Json`, `Ndjson`, `Sse`, `Cbor`, `CborSeq`, plus `InvalidInput` formats, round-trip CBOR/CBOR-seq decoding via `cbor::decode_cbor_value`, and unchanged `WireFormat::write` regression tests.

### Verification Commands (run in `E:\repo\github\sylin-org\LinqR`)
```powershell
cargo test -p linqr-codec
cargo test -p linqr-codec --doc
cargo clippy -p linqr-codec --all-targets -- -D warnings
cargo tree -p linqr -e normal
```

---

## `WP-V3.2` — Observable `PreparedAnswer`, Error-Kind-Only Tracing & Typed Join Branch (`F-06`, `F-09`)

- **Repo / Lane / Tier:** `LinqR` / Lane B / Mid
- **Depends On:** None (`READY`)
- **Read First:**
  - `adapters/linqr-wire/src/exec.rs`
  - `adapters/linqr-wire/src/lib.rs`
  - `adapters/linqr-tracing/src/lib.rs`
  - `core/linqr/src/exec.rs` (read-only reference for `ExecSync`, `ExecAsync`, `AskTarget`, `Observe`)
  - `core/linqr/src/exec/terminals.rs` (read-only reference for `AskTarget`)
- **Allowed to Edit / Create:**
  - `adapters/linqr-wire/src/exec.rs`
  - `adapters/linqr-wire/src/lib.rs`
  - `adapters/linqr-wire/tests/*`
  - `adapters/linqr-tracing/src/lib.rs`
  - `adapters/linqr-tracing/tests/*`
- **Do NOT Touch:** `core/`, `storage/`, `adapters/linqr-stream/`, `adapters/linqr-codec/`, `S²` source files.

### Design Contract

#### Part 1 (`F-06`): Native Observation of `PreparedAnswer` + Privacy-Safe Error Kinds
1. **In `adapters/linqr-wire/src/exec.rs`:**
   - Generalize `ExecSync<S>` and `ExecAsync<S>` for `&'g PreparedAnswer<T>` from `Mon = ()` to generic `Mon: Observe<()>` (keeping `Mon = ()` behavior identical when unmonitored).
   - Because inner `Intent` questions have different `Item` types (`ScalarRow` for rows/groups/pages/summary, `()` for count/exists), introduce a private lifecycle-only observer wrapper (e.g., `struct LifecycleAdapter<Mon>(Mon)`) that implements `Observe<ScalarRow>` and `Observe<()>` by forwarding `on_start`, `on_progress`, `on_finish`, `on_error`, and `on_cancel` — and **never** forwarding row payloads.
   - If `PreparedAnswer` fails during pre-execution demand narrowing (`self.narrow(...)` returns `Err(wire_err)`), invoke `monitor.on_error(&wire_err, Progress::default())` before returning `Err(wire_err.into())` so rejected queries still emit `on_error`.
   - Implement `linqr::exec::AskTarget<S, T, linqr::ir::WholeRow, D>` for `&'g PreparedAnswer<T>` (where `D: linqr::exec::Answer<S, &'g PreparedAnswer<T>>`, validating that `plan.stages().is_empty()` or prepending a filter-only plan cleanly if non-empty — prefer clean handling: if `!plan.stages().is_empty()`, compose `Rule::try_from(plan)` onto the source or return `WireError::UnsupportedOperation` if non-filter stages appear; verify `rows.observe(mon).ask(&prepared)` and `rows.measure().ask(&prepared)` work seamlessly on both sync (`Vec<T>`, `&[T]`) and async sources!).
   - Also expose a tiny canonical classification helper on `WireExecError<E>`:
     - `pub fn kind_label(&self) -> &'static str` (e.g., `"access_denied"`, `"unknown_field"`, `"type_mismatch"`, `"invalid_cursor"`, `"limit_exceeded"`, `"unsupported"`, `"complexity"`, `"wire"`, `"source"`) so observability layers never need to format untrusted error text.
2. **In `adapters/linqr-tracing/src/lib.rs`:**
   - Keep `TracingMonitor::new(op)` default behavior **unchanged** for existing tests.
   - Add an opt-in builder method `pub fn with_error_kinds_only(mut self, enabled: bool) -> Self` (default `false`):
     - When `true`, `on_error` MUST NOT format `error = %err` (which may contain field names, user values, or source details). Instead, log `event = "linqr.error"`, `operation = %op`, `yielded`, `seen`, and `error_kind = "error"` (or a static non-allocating classification without interpolating `err`'s `Display` output).
   - Add a sentinel regression test proving that when `rows.observe(TracingMonitor::new("op").with_error_kinds_only(true).monitor()).ask(&prepared)` runs on both a matching query, a veiled query, and a denied/failing query containing a secret sentinel string, the sentinel **never** appears in any emitted tracing event or field!

#### Part 2 (`F-09`): Direct Typed Permitted Branch for Local Joins (`locally`)
Currently a host correlating a parent collection with a permitted wire filter on a child entity `C` has to run `PreparedAnswer<C>` to `WireResponse::Rows(Vec<Value>)`, unpack JSON strings, and allocate throwaway wrapper structs to feed `locally((&left, &right), budget)`.
1. Add a clean, permit-preserving method on `AuthorizedRule<T>` (and/or `PreparedAnswer<T>` where appropriate):
   - Expose `AuthorizedRule<T>`'s authorized filter safely without ever leaking an unpermitted `Rule<T>`:
     - `AuthorizedRule<T>::restrict<'a, S>(&'a self, source: S) -> Restricted<'a, ...>` or `AuthorizedRule<T>::select_matching<S>(...)` OR a `TypedSelection<T>` / `AuthorizedRule::rows()` / `AuthorizedRule::on(source)` method that applies **both** `self.permit` (row scope + column grants) AND `self.filter` directly onto a typed source `S` (or `locally((&left, &right), budget)` child input!), preserving `T` (or a caller-chosen permitted projection) with zero JSON serialization!
   - Double-check LinqR's existing security invariant from `ROADMAP.md` M10.4 (`scoped_permit` was intentionally removed because a column-veiling permit cannot silently become a row-only join input unless column access is checked!):
     - Therefore, any typed branch derived from `AuthorizedRule<T>` or `PreparedAnswer<T>` MUST **either**:
       - Check that the caller-requested key/predicate column(s) are explicitly permitted (non-denied, non-veiled for `ColumnUsage::Filter`) against `self.permit`, e.g.:
         - `AuthorizedRule<T>::permitted_rule(&self) -> Result<Rule<T>, WireError>`? NO — never strip `self.permit`'s row scope! Instead combine `self.permit`'s row scope AND `self.filter`! Wait: check whether `Permit<'static, T>` exposes its row scope or if `source.under(&self.permit)` already enforces it!
         - Better yet: `AuthorizedRule<T>::filter_on<S>(&self, source: S, join_columns: &[&str]) -> Result<Vec<T>, WireExecError<...>>` OR a `PermittedBranch<T>` / `AuthorizedRule::matching_rows(&self, source: &[T])` / `AuthorizedRule::apply_to(source)` that:
           1. Validates `join_columns` against `self.permit.columns()` (requiring `ColumnUsage::Filter` AND rejecting veiled columns with `WireError::AccessDenied` — so a veiled column can NEVER be probed via a join key!).
           2. Executes under `self.permit` (applying both the permit's row scope and `self.filter`!).
           3. Returns typed `Vec<T>` (or a bounded `Vec<T>` with `max_rows` check, or an `AuthorizedJoinInput` usable directly with `locally`) with **zero JSON serialization and zero throwaway struct allocations**!
   - Also check `AuthorizedRule<T>::permit(&self)` / `AuthorizedRule<T>::with_limit(max_rows)` so hosts can pass a bounded permitted child slice directly into `locally((&parents, &filtered_children), budget)` while honoring both row scope and column grants (including refusing veiled join keys!).
2. Add tests in `adapters/linqr-wire/tests/` covering:
   - End-to-end `locally((&parents, &children), budget)` semi-join (`with` and `without`) using the typed permitted branch directly on `T` (zero JSON round-trip).
   - Permit row-scope enforcement (out-of-scope child rows never join).
   - Veiled/denied join key column refusal (`WireError::AccessDenied`) before touching rows.
   - Capacity/budget overflow refusal (`TakeExceedsLimit` or `SnapshotCapacityExceeded`).

### Verification Commands (run in `E:\repo\github\sylin-org\LinqR`)
```powershell
cargo test -p linqr-wire -p linqr-tracing
cargo test -p linqr-wire -p linqr-tracing --doc
cargo clippy -p linqr-wire -p linqr-tracing --all-targets -- -D warnings
cargo tree -p linqr -e normal
```

---

## `WP-V3.3` — Bounded Per-Key Sustained Condition Operator (`F-10`)

- **Repo / Lane / Tier:** `LinqR` / Lane C / Mid
- **Depends On:** None (`READY`)
- **Read First:**
  - `docs/adr/0059-explicit-time-sliding-windows-and-replay.md`
  - `adapters/linqr-stream/src/window.rs`
  - `adapters/linqr-stream/src/lib.rs`
- **Allowed to Edit / Create:**
  - `adapters/linqr-stream/src/sustained.rs` (new)
  - `adapters/linqr-stream/src/window.rs` (shared validation helpers if clean)
  - `adapters/linqr-stream/src/lib.rs` (re-export only)
  - `adapters/linqr-stream/tests/*`
- **Do NOT Touch:** `core/`, `storage/`, `adapters/linqr-stream/src/keyed.rs` (reserved for `WP-V3.6`), `adapters/linqr-wire/`, `S²` source files.

### Design Contract
ADR 0059 established zero-clock explicit-time streaming via `TimedInput<T>` (`Arrival { at, row }` and `Tick(at)`) and `TimeWindowError`. Sliding counts (`Feed::window`) count arrivals in `(t - window, t]`, which cannot express *"metric key `k` has continuously satisfied predicate `P` for at least duration `D` without recovery or absence"*.

1. **Zero Clocks:** Never call `Instant::now()` or `SystemTime::now()`. Use only explicit `Timestamp`s from `TimedInput<T>` and the same `validate_window_micros` / `i128` overflow-safe duration arithmetic as `window.rs`.
2. **Public API in `linqr-stream`:**
   - Add `Feed::sustained<K, F>(self, duration: Duration, capacity: usize, key: F) -> Sustained<S, T, K, F>` (or `SustainedInput` / `feed.sustained_by(...)` + `feed.sustained(...)` for `T: HasKey` — providing both a `key: impl Fn(&T) -> K` constructor AND a convenience constructor for `T: linqr::entity::HasKey` is super ergonomic!).
   - Evaluate a `Rule<T>` (filter-only question, reusing `TimeWindowError::ExpectedRule` if non-filter stages are passed) via `.query(rule.test()).alerts()` or `.stream(rule)` / `Answer` trait so it feels native to `Feed::window`.
   - Exact **per-key sustained episode semantics** (must match deterministic replay & live `Feed::new` identically!):
     - Track at most `capacity` active keys (`BTreeMap<K, ActiveEpisode<T>>` storing `started_at: Timestamp`, `latest: T`, `fired: bool`). Exceeding `capacity` on a new matching key fails cleanly with `TimeWindowError::CapacityExceeded { max_rows: capacity }`.
     - **On `TimedInput::Arrival { at, row }`:**
       - Enforce monotonic clock & late-arrival rules identically to `Feed::window` (`ClockRegression`, `LateArrival` against last completed tick).
       - Evaluate `rule` on `row` (propagating checked `EvalError` via `TimeWindowError::Feed`).
       - If `row` **matches**:
         - If `key` is already active: update `latest = row`, keep original `started_at` and `fired`.
         - If `key` is not active: check `active.len() < capacity` (else `CapacityExceeded`), insert `ActiveEpisode { started_at: at, latest: row, fired: false }`.
       - If `row` **does NOT match** (recovery!):
         - Remove `key` from `active` immediately (resets episode so a future match must sustain for the full `duration` again).
     - **On `TimedInput::Tick(at)`:**
       - Enforce monotonic clock (`ClockRegression`).
       - For every active key (in deterministic ascending `K` order) where `!ep.fired` and `i128::from(at.as_micros()) - i128::from(ep.started_at.as_micros()) >= i128::from(duration_micros)`:
         - Mark `ep.fired = true` (fires **once** per uninterrupted episode — no duplicate firing on subsequent ticks while still matching!).
         - Emit `SustainedMatch<K, T> { key, started_at, triggered_at: at, row: ep.latest.clone() }`.
     - **Optional absence/expiry support:** Support an optional `TimedInput` or `SustainedInput` / explicit `clear_absent` or `.with_max_gap(Duration)` (or `TimedInput::Absent(key)`? Keep `TimedInput<T>` untouched so existing callers don't break! If a caller wants absence clearing on a snapshot batch, `.with_stale_after(Duration)` or a `reset_key` / snapshot-batch tick helper is clean and keeps `TimedInput<T>` 100% backward-compatible!). Think about S²'s metric watch: S² observes periodic metric snapshots where a metric disappearing from a snapshot resets its sustained timer. Supporting optional `.with_max_silence(Duration)` (expiring any active key whose `last_seen_at < tick - max_silence` before firing!) OR an additive `SustainedInput<K, T>` enum (`Arrival { at, row }`, `Absent { at, key }`, `Tick(at)`) with `From<TimedInput<T>>` gives BOTH zero-friction `TimedInput<T>` parity AND exact absence clearing!
       - **Recommended clean design:** Implement on `TimedInput<T>` directly AND support optional `.expire_after(max_silence: Duration)` (so if no fresh sample for a key arrives within `max_silence`, it clears on tick) AND/OR a `SustainedTracker<K, T>` pure state-machine struct (`push_arrival`, `mark_absent`, `advance_tick`) that powers the async `Stream`! Exposing the pure synchronous `SustainedTracker<K, T>` state machine alongside `Feed::sustained` lets BOTH async `Feed` consumers AND synchronous snapshot-diff loops (like S²'s watch engine!) reuse the **exact same verified state machine** with zero duplication!
   - Enforce `MissingFinalTick`, `InvalidWindow`, zero-poll startup error checks, `PollBudgetGuard` fairness, and drop cancellation identically to `SlidingWindowCount`.
3. Add comprehensive tests in `adapters/linqr-stream/tests/sustained.rs`:
   - Exact microsecond boundary (`started_at + duration - 1µs` does NOT fire; `started_at + duration` DOES fire).
   - Fires exactly once per episode (subsequent ticks/matching arrivals do not re-fire).
   - Recovery (non-matching arrival) resets the episode; re-entering requires a fresh full `duration`.
   - Absence (`mark_absent` / `expire_after`) resets the episode.
   - Multi-key deterministic ascending-key ordering when two keys cross `duration` on the same tick.
   - Capacity enforcement (`CapacityExceeded`), `ClockRegression`, `LateArrival`, `MissingFinalTick`, `InvalidWindow`, `ExpectedRule`.
   - Live async `Feed::new` vs deterministic `Feed::replay` equivalence (zero sleeps!).

### Verification Commands (run in `E:\repo\github\sylin-org\LinqR`)
```powershell
cargo test -p linqr-stream
cargo test -p linqr-stream --doc
cargo clippy -p linqr-stream --all-targets -- -D warnings
cargo tree -p linqr -e normal
```

---

## `WP-V3.4` — Single-File Invalidations Surviving Atomic Replace-by-Rename (`F-11`)

- **Repo / Lane / Tier:** `LinqR` / Lane D / Small
- **Depends On:** None (`READY`)
- **Read First:**
  - `adapters/linqr-fs/src/lib.rs`
  - `adapters/linqr-fs/src/scan.rs` (lines 500–760)
- **Allowed to Edit / Create:**
  - `adapters/linqr-fs/src/lib.rs`
  - `adapters/linqr-fs/src/scan.rs`
  - `adapters/linqr-fs/tests/*`
- **Do NOT Touch:** `core/`, `storage/`, other `adapters/`, `S²` source files.

### Design Contract
Currently `fs.entries(dir).signals()` watches an entire directory tree recursively and emits `()` on **any** file change anywhere in that tree. Single-file consumers (config files, policy files, raw image targets) suffer spurious wakeups from sibling files and lose watches when editors/writers perform atomic write-temp-then-rename replacements.

1. Keep `Entries::signals()` and `FsSignals` **100% unchanged**.
2. Add a literal single-file watch API on `FileSystem` (and re-export in `prelude`):
   - `fs.file_signals(path: impl AsRef<Path>) -> Result<PathSignals, FeedError>` (and/or `FileTarget::new(path).signals()` / `fs.path(path).signals()`).
   - `PathSignals` implements `futures_core::Stream<Item = ()>` (with bounded channel capacity 1 so bursts naturally coalesce without unbounded memory growth, and zero background polling timer).
3. **Critical Implementation Semantics:**
   - Validate `path`: must have a literal parent directory (`path.parent()`) and a normal `file_name()`. Reject empty paths, root-only paths (`/` or `C:\`), or paths whose parent directory does not exist (returning `FeedError::Input(ErrorKind::NotFound | InvalidInput, ...)`). Note: the target file itself MAY or MAY NOT exist yet when subscribing (watching the parent directory allows detecting initial creation AND delete-then-recreate AND atomic temp-file rename onto the target!).
   - Watch the canonicalized parent directory via `notify` (non-recursively — `RecursiveMode::NonRecursive` — or sharing a parent watcher, **not** traversing nested subdirectories!).
   - Filter incoming `notify::Event`s strictly:
     - Ignore `EventKind::Access(_)` unless `event.need_rescan()`.
     - Forward a signal ONLY when `event.need_rescan()` is true, OR `event` is an error (fail-safe rescan signal), OR at least one path in `event.paths` matches the target file name in the canonicalized parent directory (handle case sensitivity honestly: exact `file_name()` match on Unix, case-insensitive `file_name()` comparison on Windows so `Policy.json` vs `policy.json` never misses a rename!).
   - **Zero spurious wakeups for sibling edits:** editing/creating/deleting `other.txt` in the same parent directory MUST NOT emit a signal on `PathSignals`.
   - **Survives atomic replace-by-rename:** writing `target.tmp` in the same directory and calling `std::fs::rename(&tmp, &target)` MUST emit a signal and keep the subscription alive for subsequent replacements!
   - **Clean teardown:** dropping `PathSignals` immediately drops its `notify` subscription / watcher handle with zero leaked threads or watchers.
4. Add cross-platform tests in `adapters/linqr-fs/tests/`:
   - In-place modification emits signal.
   - Atomic temp-file write + rename emits signal (twice in a row, proving survival across replacement).
   - Unrelated sibling file write in the same parent directory does **not** emit a signal (within a bounded quiet window).
   - File deletion and recreation both emit signals.
   - Missing parent directory returns explicit `FeedError`.
   - Dropping `PathSignals` releases the watcher cleanly.

### Verification Commands (run in `E:\repo\github\sylin-org\LinqR`)
```powershell
cargo test -p linqr-fs
cargo test -p linqr-fs --doc
cargo clippy -p linqr-fs --all-targets -- -D warnings
cargo tree -p linqr -e normal
```

---

## `WP-V3.5` — Managed Bounded Append-Only History / Time-Series Table (`F-12`)

- **Repo / Lane / Tier:** `LinqR` / Lane E / Mid
- **Depends On:** None (`READY`)
- **Read First:**
  - `adapters/linqr-sqlite/src/lib.rs`
  - `adapters/linqr-sqlite/src/driver/mod.rs`
  - `adapters/linqr-sqlite/src/driver/codec.rs`
- **Allowed to Edit / Create:**
  - `adapters/linqr-sqlite/src/history.rs` (new)
  - `adapters/linqr-sqlite/src/lib.rs`
  - `adapters/linqr-sqlite/src/driver/mod.rs`
  - `adapters/linqr-sqlite/tests/*`
- **Do NOT Touch:** `core/`, `storage/`, `adapters/linqr-sqlite/src/driver/session.rs` (do not touch `unsafe impl Send`), other `adapters/`, `S²` source files.

### Design Contract
Currently `db.create_table::<T>()` and `Dataset::verify()` enforce `#[linqr(key)]` as `PRIMARY KEY` (unique), which fits live entity tables but prevents storing repeated historical observations of the same entity `T` over time — forcing callers to write fragile raw SQL staging tables and `CREATE TEMP TRIGGER` DDL.

1. Keep existing `create_table`, `insert`, `replace_rows`, and `Dataset::verify` **100% unchanged**.
2. Add a clean, domain-agnostic managed history table API in `adapters/linqr-sqlite/src/history.rs` (re-exported from `linqr_sqlite`):
   - `HistoryRetention`:
     - `HistoryRetention::MaxRows(usize)` (must be `1..=i64::MAX as usize`; `0` returns explicit `StorageError`).
     - `HistoryRetention::Unbounded` (for read-only inspection or unbounded append).
   - `HistoryTable<'a, F, T>` (or `HistoryTable<F, T>` matching `Table<'static, SqliteDriver<F>, T>`):
     - Created/opened via methods on `SqliteDriver<F>` / `Db`:
       - `db.open_history::<T>(name: impl Into<String>, retention: HistoryRetention) -> Result<HistoryTable<...>, StorageError>` (creates the table if missing on a writable connection, or verifies strictly on reopen — failing closed on any column/type/key schema drift!).
       - `db.open_history_readonly::<T>(name: impl Into<String>) -> Result<HistoryTable<...>, StorageError>` (requires the table to already exist and match `T`'s verified history schema; never creates or mutates).
   - **Table Schema & Verification:**
     - Stores an independent monotonic sequence column `_linqr_seq INTEGER PRIMARY KEY AUTOINCREMENT` (or `INTEGER PRIMARY KEY`, deterministic monotonic ascending sequence) PLUS all mapped columns of `T` (using the exact same `column_name` & SQLite column types as `create_table_on_conn::<T>`, WITHOUT a `PRIMARY KEY` / `UNIQUE` constraint on `T`'s live `#[linqr(key)]` columns so repeated snapshots of the same entity ID are stored cleanly!).
     - Optional metadata column? Keep the table columns minimal and clean: `_linqr_seq INTEGER PRIMARY KEY` + `T`'s columns (plus optional `recorded_at_ms`? No — if a caller wants timestamps on `T`, `T` can carry its own field or the caller can query `recorded_at` in a companion journal; keeping the history table strictly `_linqr_seq` + `T`'s columns means `Table<'static, SqliteDriver<F>, T>` can query the history table **directly** using every existing LinqR query, filter, sort, group_by, aggregate, and `Permit`!).
     - **CRITICAL:** Verify that standard `Table::named(driver, name)` queries against the history table work cleanly! Since SQLite `SELECT col1, col2, ... FROM history_table` selects `T`'s columns by name (ignoring extra `_linqr_seq`), a `HistoryTable` can expose `.table() -> Table<'static, SqliteDriver<F>, T>` so the caller gets **100% of LinqR's full query, `Permit`, `WireQuery`, `group_by`, `aggregate`, and `order_by` power** for free!
     - **Schema drift protection (fail closed):** On open/reopen, inspect `PRAGMA table_xinfo(quoted)` and verify exact column names, types, nullability, and `_linqr_seq` `INTEGER PRIMARY KEY` — rejecting missing tables (in readonly mode), missing/renamed/extra columns, wrong column types, or corrupted primary key with `StorageError`.
   - **Atomic Bounded Append & Eviction:**
     - `history.append(&rows) -> Result<RangeInclusive<i64> / Vec<i64> / usize, StorageError>` (encodes rows using `encode_rows`, inserts them in a single atomic transaction/savepoint, and if `HistoryRetention::MaxRows(cap)` is configured, atomically deletes oldest rows beyond `cap` ordered by `_linqr_seq DESC LIMIT -1 OFFSET cap` — or `WHERE _linqr_seq <= max_seq - cap` — inside the **same** transaction so a partial append or crash never leaves the table over budget!).
     - Also support `history.count() -> Result<u64, StorageError>` and `history.latest_sequence() -> Result<Option<i64>, StorageError>`.
     - Verify edge cases: appending a batch larger than `cap` retains only the newest `cap` rows in exact order; appending an empty slice is a no-op; `cap == 0` is rejected before touching the DB; duplicate entity keys across appends succeed and remain queryable.
3. Add thorough tests in `adapters/linqr-sqlite/tests/history.rs`:
   - Repeated entity IDs across multiple appends succeed and all versions are queryable via `.table()`.
   - Full `Permit` veiling/predicate denial + `WireQuery` grouping/aggregates work directly on `history.table()`.
   - Atomic retention cap eviction (steady-state appends AND single batch larger than `cap`).
   - Reopen verification succeeds on matching schema and fails closed on altered/missing column or wrong type.
   - Read-only open on an existing database queries cleanly without creating tables or mutating rows, and fails on missing table.
   - Works on both `db.blocking()` (zero worker thread spawned!) and async `Db`.

### Verification Commands (run in `E:\repo\github\sylin-org\LinqR`)
```powershell
cargo test -p linqr-sqlite
cargo test -p linqr-sqlite --doc
cargo clippy -p linqr-sqlite --all-targets -- -D warnings
cargo tree -p linqr -e normal
```

---

## `WP-V3.6` — Ordered Complete Keyed Selections & Host-Supplied Identity Keys (`F-05`, `A-02`)

- **Repo / Lane / Tier:** `LinqR` / Lane B+C / Mid
- **Depends On:** `WP-V3.2`, `WP-V3.3` (`BLOCKED` until both are `NEEDS_REVIEW` or `DONE` — zero file conflicts!)
- **Read First:**
  - `adapters/linqr-wire/src/lib.rs` (`validate`, `AllOrError`)
  - `adapters/linqr-wire/src/compile.rs` (`resolve_keyed_projection`, `resolve_sort_specs`)
  - `adapters/linqr-wire/src/exec.rs` (`Projection`, `Requests<T, AllOrError>`, `KeyedSelection<T>`, `AuthorizedRule<T>`)
  - `adapters/linqr-stream/src/keyed.rs` (`KeyedView`, `KeyedChange`, `ordered_snapshot`)
- **Allowed to Edit / Create:**
  - `adapters/linqr-wire/src/{lib.rs,compile.rs,exec.rs,schema.rs}`
  - `adapters/linqr-wire/tests/*`
  - `adapters/linqr-stream/src/{keyed.rs,lib.rs}`
  - `adapters/linqr-stream/tests/*`
- **Do NOT Touch:** `core/`, `storage/`, `adapters/linqr-codec/`, `adapters/linqr-tracing/`, `adapters/linqr-fs/`, `adapters/linqr-sqlite/`, `S²` source files.

### Design Contract

#### Part 1 (`F-05`): Ordered Complete Keyed Selections with Presentation-Ordered Baseline
Currently `WireDelivery::KeyedSnapshot` rejects `order_by` outright, and `KeyedView::snapshots` always sorts its initial `KeyedChange::Baseline` in ascending key order — forcing hosts that want an initially sorted watch view (e.g., `watch processes orderby cpu desc`) to compile and execute the query twice.

1. **In `adapters/linqr-wire`:**
   - Keep `Requests<T, AllOrError>` default behavior **backward compatible** (or allow `order_by` opt-in via `Requests<T, AllOrError>::with_ordering()` — **WAIT:** check if existing `linqr-wire` tests explicitly assert that `KeyedSnapshot` rejects `order_by`! Read `adapters/linqr-wire/tests/` first! If existing tests assert `KeyedSnapshot` rejects `order_by` by default, make ordered keyed snapshots explicitly opt-in via `permit.answers(AllOrError { max_rows }).allow_ordering()` so zero existing tests break and default strictness is preserved!).
   - When ordering is enabled and `request.order_by` is non-empty:
     - Validate sort specs via `resolve_sort_specs` (reusing `DemandRecorder`, so veiled/denied sort fields are refused and replayed on every ask!).
     - Apply `.order_by(...)` to the compiled `KeyedSelection` snapshot question BEFORE `.take(max_rows + 1)` (preserving exact capacity overflow detection — `rows.len() > max_rows` still fails with `SnapshotCapacityExceeded` before emitting anything!).
     - Note: incremental `present(&row)` / `change(before, after)` and `subscribe(router)` remain unchanged (they evaluate row membership and key/value deltas independently of initial display order).
2. **In `adapters/linqr-stream/src/keyed.rs`:**
   - Keep `KeyedView::new(max_rows)` default behavior **100% unchanged** (ascending key order baseline).
   - Add an opt-in builder / mode on `KeyedView<K, V>`:
     - `KeyedView::new(max_rows).preserve_baseline_order()` (or `KeyedView::preserving_baseline_order(max_rows)`).
     - Still validates `incoming.len() <= max_rows` (`CapacityExceeded`) and key uniqueness (`DuplicateKey` — checking uniqueness via a `BTreeMap` or `BTreeSet` without destroying the original `Vec<(K, V)>` presentation order!) BEFORE emitting `KeyedChange::Baseline(incoming)` in the exact presentation order supplied by the complete snapshot!
     - Subsequent `KeyedChange::Batch` diffs reconcile identically against the internal `BTreeMap<K, V>` state (exits first, then enters/modifies in ascending key order), preserving all existing revision/stale/duplicate/overflow guarantees.

#### Part 2 (`A-02`): Host-Supplied Identity Keys for Keyless Schemas
Currently `resolve_keyed_projection` requires `T::schema().key` to be non-empty, rejecting schemas without `#[linqr(key)]` (such as single-row telemetry snapshots or diagnostic tables where the host defines an observation key like `&["sensor_name"]` or composite `&["bus", "slot"]`), and `AuthorizedRule<T>` does not expose `Router<T>` subscription.

1. **In `adapters/linqr-wire`:**
   - Add an opt-in key override on `Requests<T, AllOrError>`:
     - `pub fn with_key_columns(self, keys: &[&str]) -> Self` (or `AllOrError::with_keys(...)` — keeping `AllOrError { max_rows }` struct literal construction 100% backward compatible by putting `key_columns: Option<Vec<String>>` on `Requests<T, AllOrError>`!).
     - When `key_columns` is provided:
       - Resolve each key column against `T::schema()` (unknown field → `WireError::UnknownField`).
       - Require every host-supplied key column to be permitted for projection AND **non-veiled** (matching the exact `VeilRefusal::MissingKey` / `ColumnUsage::Project` check used for schema-declared keys!).
       - Reject duplicate key columns (`WireError::DuplicateProjection` or `MissingKeyColumn`).
       - Allow an empty `keys: &[]` slice for singleton (single-row) schemas? Only if clearly documented: an empty key list produces a unit `Vec<Scalar>::new()` key so a 0-or-1-row singleton snapshot works and a 2-row snapshot triggers `KeyedError::DuplicateKey`! (Verify and test this cleanly!)
       - Hidden-key projection support: if caller `request.select` omits one of the key columns, include the key column internally in `Projection.ids` to extract `KeyedRow.0` (`Vec<Scalar>`), while keeping `KeyedRow.1` (`Value`) containing **only** the caller's explicitly selected columns! (Wait: check how `resolve_keyed_projection` currently handles omitted keys vs explicit `select` — preserve existing behavior for schema keys and ensure hidden host keys don't leak unwanted columns into the presented JSON object!)
   - On `AuthorizedRule<T>` (under `#[cfg(feature = "router")]`):
     - Add `pub fn subscribe(&self, router: &mut linqr::router::Router<T>) -> Result<linqr::router::SubId, WireError>` (matching `KeyedSelection::subscribe`, registering routing interest under `self.permit` and `self.filter` without ever weakening authorization!).
2. Add thorough tests in `adapters/linqr-wire/tests/` and `adapters/linqr-stream/tests/`:
   - Ordered complete keyed selection preserves descending sort order in `KeyedView::preserving_baseline_order` baseline, rejects `> max_rows` overflow, rejects duplicate keys before emitting anything, rejects veiled sort columns, and reconciles subsequent edits/exits identically.
   - Keyless `#[derive(Queryable)]` struct (no `#[linqr(key)]`) compiled with `.with_key_columns(&["code"])` (and composite `&["group", "code"]`, and singleton `&[]`): succeeds, produces keyed snapshots, hides unrequested key columns from JSON value if omitted from `select`, rejects veiled host keys, rejects unknown host keys, and rejects duplicate keys in `KeyedView`.
   - `AuthorizedRule::subscribe` registers cleanly on `Router<T>` and enforces permit denials.

### Verification Commands (run in `E:\repo\github\sylin-org\LinqR`)
```powershell
cargo test -p linqr-wire -p linqr-stream
cargo test -p linqr-wire -p linqr-stream --doc
cargo clippy -p linqr-wire -p linqr-stream --all-targets -- -D warnings
cargo tree -p linqr -e normal
```

---

## `Gate-1` — Coordinator Upstream API, Purity & Canary Audit

- **Owner:** Coordinator (High-tier model)
- **Depends On:** `WP-V3.1`..`WP-V3.6` all `NEEDS_REVIEW`
- **Checks:**
  1. Audit every new public API across `linqr-codec`, `linqr-wire`, `linqr-tracing`, `linqr-stream`, `linqr-fs`, `linqr-sqlite` for minimalism, naming consistency, zero S² terminology, zero new `unsafe`, and backward compatibility.
  2. Confirm `git diff --stat core/ storage/` is **empty** and `cargo tree -p linqr -e normal` matches `147a5e4` byte-for-byte.
  3. Run full `LinqR` workspace tests, doctests, and `cargo clippy --workspace --all-targets -- -D warnings`.
  4. Run unmodified `S²` canary against local `../LinqR` (via temporary `.cargo/config.toml` copied from `.cargo/config.toml.example`, then restore `Cargo.lock` and remove `.cargo/config.toml` if needed) confirming zero breaking changes to `S²`.
  5. Mark `WP-V3.1`..`WP-V3.6` and `Gate-1` `DONE`, and unlock Wave 2 (`WP-V3.7`..`WP-V3.10` → `READY`).

---

# WAVE 2 — `LinqR` Docs & `S²` Dogfooding Adoption + Glue Deletion

> **Blocked until `Gate-1` is `DONE`.**
> - For `WP-V3.8`..`WP-V3.10` in `S²`: copy `e:\repo\github\sylin-org\s2\.cargo\config.toml.example` → `.cargo/config.toml` (git-ignored) so `S²` builds against the local `../LinqR` working tree. **Do NOT edit `e:\repo\github\sylin-org\s2\Cargo.toml`** — the Coordinator bumps the pinned `LinqR` commit SHA at `Gate-2`.
> - Every `S²` WP MUST record exact **before/after physical line counts** in `LEDGER.md`.

---

## `WP-V3.7` — `LinqR` Public Docs, Checked Examples & ADR 0060

- **Repo / Lane / Tier:** `LinqR` / Lane A / Small
- **Depends On:** `Gate-1` (`BLOCKED`)
- **Read First:**
  - `docs/adr/0059-explicit-time-sliding-windows-and-replay.md`
  - `docs/ADAPTERS.md`, `docs/ROADMAP.md`, `docs/QUICKSHEET.md`, `docs/tests/src/lib.rs` (or `docs/tests/cases.rs`)
  - READMEs of the 6 updated adapter crates
- **Allowed to Edit / Create:**
  - `adapters/linqr-{codec,wire,tracing,stream,fs,sqlite}/README.md`
  - `docs/adr/0060-sustained-streams-and-managed-history.md` (new)
  - `docs/{ADAPTERS,QUERY,QUICKSHEET,ROADMAP}.md`
  - `docs/tests/*` (checked documentation snippets only)
- **Do NOT Touch:** `core/`, `storage/`, adapter `src/` files, `S²` source files.

### Deliverable
- Document all 8 new `v0.3` adapter capabilities concisely in their adapter READMEs and `docs/ADAPTERS.md` / `docs/ROADMAP.md`.
- Add concise ADR 0060 recording the explicit-time sustained condition state machine (`F-10`) and managed bounded SQLite history table (`F-12`) design decisions and scope boundaries.
- Add checked doc examples (`cargo test -p linqr-doc-tests` + crate doctests) verifying the new public surfaces compile and pass.
- Zero S² terms, zero broken relative Markdown links, zero AI filler.

### Verification Commands (run in `E:\repo\github\sylin-org\LinqR`)
```powershell
cargo test -p linqr-doc-tests
cargo test -p linqr-codec -p linqr-wire -p linqr-tracing -p linqr-stream -p linqr-fs -p linqr-sqlite --doc
cargo clippy --workspace --all-targets -- -D warnings
```

---

## `WP-V3.8` — `S²` Adoption: Bare-Row Framing, Observed `PreparedAnswer` & Typed Joins (`A-01`, `F-06`, `F-09`)

- **Repo / Lane / Tier:** `S²` / Lane B / Mid
- **Depends On:** `Gate-1` (`BLOCKED`)
- **Read First:**
  - `crates/s2-engine/src/lib.rs` (`encode_rows_for`)
  - `crates/s2-engine/src/query_exec.rs` (`ask_rows`, `correlate`)
  - `crates/s2-web/src/routes/query.rs`
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/{lib.rs,query_exec.rs,codec.rs}`
  - `crates/s2-web/src/routes/query.rs`
  - `crates/s2-engine/src/tests.rs` (new regression tests if needed)
- **Do NOT Touch:** `Cargo.toml`, `crates/s2-engine/src/watch/`, `crates/s2-engine/src/history.rs`, `../LinqR`.

### Deliverable
1. **Adopt `A-01`:** Replace `encode_rows_for` manual JSON/NDJSON/CBOR/CBOR-seq bare-row framing in `s2-engine/src/lib.rs` and `s2-web/src/routes/query.rs` with `linqr_codec::WireFormat::write_rows` / `WireFraming::BareRows` (preserving exact v1 HTTP/CLI wire contracts, Protobuf, and raw image maps).
2. **Adopt `F-06`:** Replace the manual `ask_rows` start/elapsed/finish tracing workaround in `crates/s2-engine/src/query_exec.rs` with native `rows.observe(TracingMonitor::new(label).with_error_kinds_only(true).monitor()).ask(&question)` (keeping the zero-leak sentinel test passing!).
3. **Adopt `F-09`:** Replace the JSON-round-trip `RelationKey` allocation in `correlate()` (`crates/s2-engine/src/query_exec.rs`) with `linqr_wire`'s typed permitted branch directly feeding `locally((&left, &right), budget)` (preserving exact case folding for `service_id`, parent order, bounded join budget, and child policy enforcement).
4. Record exact before/after physical line counts in `LEDGER.md` (net deletion expected!).

### Verification Commands (run in `e:\repo\github\sylin-org\s2`, with local `.cargo/config.toml`)
```powershell
cargo test -p s2-engine -p s2-web -- --test-threads=1
cargo clippy -p s2-engine -p s2-web --all-targets --no-deps -- -D warnings
```

---

## `WP-V3.9` — `S²` Adoption: Ordered/Host-Keyed Watches, Sustained Alerts & Single-File Signals (`F-05`, `A-02`, `F-10`, `F-11`)

- **Repo / Lane / Tier:** `S²` / Lane C / Mid
- **Depends On:** `Gate-1` (`BLOCKED`)
- **Read First:**
  - `crates/s2-engine/src/watch/inventory.rs`
  - `crates/s2-engine/src/watch/mod.rs`
  - `crates/s2-engine/src/transitions.rs`
  - `crates/s2-engine/src/pipeline/`
  - `crates/s2-web/src/auth.rs`
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/watch/*`
  - `crates/s2-engine/src/transitions.rs`
  - `crates/s2-engine/src/pipeline/*`
  - `crates/s2-web/src/auth.rs`
- **Do NOT Touch:** `Cargo.toml`, `crates/s2-engine/src/query_exec.rs`, `crates/s2-engine/src/history.rs`, `../LinqR`.

### Deliverable
1. **Adopt `F-05` + `A-02`:** In `crates/s2-engine/src/watch/inventory.rs`, delete the double-compiled `ordered` closure AND the `Plan::Table` workaround; use `KeyedSelection` with `.allow_ordering()` + `.with_key_columns(...)` and `KeyedView::preserving_baseline_order` (preserving exact ordered baseline parity, hidden keys, duplicate-identity refusal, and shared `Router<T>` cancellation).
2. **Adopt `F-10`:** Replace S²'s hand-rolled sustained metric map/state machine (`watch metrics where current_value > 80 for 10s`) with `linqr_stream`'s verified sustained operator/tracker (keeping deterministic zero-sleep replay tests passing!).
3. **Adopt `F-11`:** Replace directory-wide `Entries::signals()` + unrelated-file filtering in raw image watching (`crates/s2-engine/src/pipeline/`) and `S2_POLICY_HOT_RELOAD=1` (`crates/s2-web/src/auth.rs`) with `linqr_fs`'s `PathSignals` surviving atomic replace-by-rename (keeping malformed-edit retention, 1 MiB cap, and zero-idle teardown tests passing!).
4. Record exact before/after physical line counts in `LEDGER.md` (substantial net deletion expected!).

### Verification Commands (run in `e:\repo\github\sylin-org\s2`, with local `.cargo/config.toml`)
```powershell
cargo test -p s2-engine -p s2-web -- --test-threads=1
cargo clippy -p s2-engine -p s2-web --all-targets --no-deps -- -D warnings
```

---

## `WP-V3.10` — `S²` Adoption: Managed Bounded SQLite History (`F-12`)

- **Repo / Lane / Tier:** `S²` / Lane D / Small
- **Depends On:** `Gate-1` (`BLOCKED`)
- **Read First:**
  - `crates/s2-engine/src/history.rs`
- **Allowed to Edit / Create:**
  - `crates/s2-engine/src/history.rs`
- **Do NOT Touch:** `Cargo.toml`, other `crates/`, `../LinqR`.

### Deliverable
1. **Adopt `F-12`:** Replace the manual `input_{name}` staging tables, `pragma_table_info` DDL assembly, and `capture_{name}` / `expire_{name}` / `bound_history` raw `CREATE TEMP TRIGGER` SQL in `crates/s2-engine/src/history.rs` with `linqr_sqlite`'s managed `HistoryTable<T>` / `open_history` / `open_history_readonly` API.
2. Preserve all existing `history` guarantees:
   - Opt-in `history` feature only (zero SQLite in default `s2-cli` / `s2-engine` normal dep trees).
   - Zero background threads (`db.blocking()`).
   - Fail closed on schema drift, strict `0o700` Unix dir creation, caller-ring `Permit` veiling & predicate denial on history reads, atomic bounded retention, and live-cursor rejection.
   - Note: check whether `journal` (raw host snapshots / receipts / transitions) also fits cleanly as a `HistoryTable<Record>` with `HistoryRetention::MaxRows(capacity)`!
3. Keep all 8+ history tests passing (plus any new regression tests), and record exact before/after physical line counts in `LEDGER.md`.

### Verification Commands (run in `e:\repo\github\sylin-org\s2`, with local `.cargo/config.toml`)
```powershell
cargo test -p s2-engine --features history history -- --test-threads=1
cargo test -p s2-engine --features history -- --test-threads=1
cargo clippy -p s2-engine --features history --all-targets --no-deps -- -D warnings
cargo clippy -p s2-cli --features history --all-targets --no-deps -- -D warnings
cargo tree -p s2-cli -e normal | Select-String -Pattern "sqlite|rusqlite"
```
*(The final `Select-String` must return zero matches!)*

---

## `Gate-2` — Coordinator Final Dual-Repo Audit, Pin Sync & Verification

- **Owner:** Coordinator (High-tier model)
- **Depends On:** `WP-V3.7`..`WP-V3.10` all `NEEDS_REVIEW`
- **Checks:**
  1. Audit `LinqR` diff (`WP-V3.7` + Wave 1): pure `cargo tree -p linqr -e normal`, 0 edits to `core/`/`storage/`, full `LinqR` workspace tests + `linqr-doc-tests` + strict Clippy.
  2. Commit & push `LinqR` changes on `dev` (recording exact commit SHA).
  3. Audit `S²` diff (`WP-V3.8`..`WP-V3.10`): verify net glue deletion, 0 `Permit::unrestricted()`, 0 SQLite in default `s2-cli`, 0 PII.
  4. Remove local `.cargo/config.toml` override in `S²`, update `S²`'s `Cargo.toml` LinqR Git `rev` to the newly pushed `LinqR` SHA, update `Cargo.lock`, and run full standalone verification:
     - `cargo test --workspace -- --test-threads=1`
     - `cargo test -p s2-engine --no-default-features -- --test-threads=1`
     - `cargo test -p s2-engine --features history history -- --test-threads=1`
     - `cargo test -p s2-engine --test verify_rules`
     - `cargo clippy --workspace --all-targets --no-deps -- -D warnings`
     - `.\scripts\build-release.ps1 -Check` (Windows, Linux musl, FreeBSD + SHA256 verification).
  5. Close all 8 backlog items in `LEDGER.md`, mark `Gate-2` `DONE`, and prepare `S²:Prelude v0.2.0` / `LinqR v0.3` release readiness.
