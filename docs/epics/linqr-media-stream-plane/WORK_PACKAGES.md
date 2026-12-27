# Work Packages: LinqR Stream Plane & Modular `s2-media` Graph

Read [README.md](README.md) and [LEDGER.md](LEDGER.md) before starting. Execute packages **in order within the authorized wave** and **stop cleanly at the wave's Coordinator Gate**.

---

# Wave 1 — `LinqR` General-Purpose Stream Plane Primitives (`E:\repo\github\sylin-org\LinqR`)

*Constraint: Zero media-specific concepts, zero codecs/DSP, and zero new direct dependencies in `core/linqr` (`cargo tree -p linqr -e normal` must remain `linqr-macros` only).*

## `WP-M1.1` — `#[linqr(ignore)]` DX Synonym & Zero-Copy Opaque Payload Proof

- **Goal:** Provide `#[linqr(ignore)]` as a zero-overhead DX synonym for `#[linqr(skip)]` (same single `out.skip = true` mechanism at macro parse time) and prove zero-copy pass-through of `Arc` payloads through `linqr-stream`.
- **Deliverables:**
  1. In `core/linqr-macros/src/derive/struct_derive.rs`, accept `#[linqr(ignore)]` identically to `#[linqr(skip)]` (`m.path.is_ident("skip") || m.path.is_ident("ignore")`), and update the unknown-option error message to mention `skip`/`ignore`.
  2. Add macro/derive tests in `core/linqr` confirming `#[linqr(ignore)]` behaves identically to `#[linqr(skip)]` on schema generation, predicates, wire serialization, and `FromRow`.
  3. Add a dedicated test in `adapters/linqr-stream` defining a `#[derive(Queryable)]` struct with `#[linqr(ignore)] payload: Arc<[f32]>` (and `Arc<[u8]>`) and proving that streaming it through `Feed::new(stream).query(...)`, `take`, `Window`, and `Sustained` preserves exact pointer identity (`Arc::ptr_eq`) with zero cloning or resetting of the payload.
  4. Document `#[linqr(skip)]` / `#[linqr(ignore)]` briefly in `core/linqr` rustdoc / guide where field attributes are listed.

## `WP-M1.2` — Bounded `O(1)` Latest-State Signal Attachment (`with_signal`) in `adapters/linqr-stream`

- **Goal:** Let any primary stream attach the latest observed value from a bounded 1-slot control/state stream (`O(1)` memory — NOT an unbounded relational stream join).
- **Deliverables:**
  1. Create `adapters/linqr-stream/src/signal.rs` and re-export clean public types from `adapters/linqr-stream/src/lib.rs`:
     - **`WithSignal<P, S, V>`** (`Stream<Item = Result<(T, V), FeedError>>` or clean typed item `Signaled<T, V> { pub item: T, pub signal: V }`) constructed via `with_signal(primary, signal_stream, initial: V)` (and optional `with_latest(primary, signal_stream)` yielding `Option<V>` before the first signal arrives).
     - Polls the signal stream greedily (bounded by `PollBudgetGuard` so a noisy signal stream cannot starve the primary stream!) to latch the latest `V` before emitting each primary item `T`.
     - Terminates cleanly the instant the primary stream closes — even if the signal stream stays open indefinitely. If the signal stream closes first, holds the last latched value until primary closes.
     - Provide a synchronous **`SignalLatch<T, V>`** (or `TimedSignalInput<T, V>`) for deterministic explicit-time replay using `Timestamp` (consistent with `window.rs` and `sustained.rs` — zero wall-clock reads inside `linqr-stream`!).
  2. Comprehensive unit & async tests covering: initial value before first signal, rapid signal updates without starving primary, primary closing while signal stays open, signal closing while primary continues, deterministic explicit-time replay, and composition with `SustainedAlerts` (e.g., `sustained` alert driving a `bool` signal attached to a primary feed).

## `WP-M1.3` — Bounded Pre-Roll Ring Trigger (`PreRoll`) in `adapters/linqr-stream`

- **Goal:** Provide a general-purpose, bounded-memory pre-roll / flight-recorder trigger combinator for explicit-time streams (equally useful for crash/log blackboxes, sensor anomalies, and media pre-roll capture).
- **Deliverables:**
  1. Create `adapters/linqr-stream/src/preroll.rs` and re-export from `adapters/linqr-stream/src/lib.rs`:
     - **`PreRollTracker<T>`** (synchronous explicit-time state machine) and **`PreRoll<S, T>`** (async `Stream` wrapper) configured with:
       - `pre_roll: Duration` (or `max_pre_items: usize` hard cap — strictly bounded `VecDeque`, never unbounded!)
       - `post_roll: Duration` (how long after a trigger to keep emitting arrivals before re-arming)
       - `max_buffered: usize` (explicit memory ceiling; evicts oldest buffered item cleanly when full)
       - Trigger via either a `Rule<T>` predicate (`PreRollTracker::new(...)`) OR an external explicit trigger (`trigger_at(ts)` / `bool` flag) so it composes seamlessly with `SustainedTracker` or `with_signal`!
     - Behavior:
       - While **Armed (idle)**: buffers recent arrivals inside `(at - pre_roll, at]` up to `max_buffered`, emitting nothing.
       - On **Trigger at `t0`**: flushes all buffered pre-roll items in exact arrival order (tagged cleanly with episode/phase metadata, e.g. `PreRollEvent { episode: u64, phase: PreRollPhase::{PreRoll, Trigger, PostRoll}, at: Timestamp, row: T }`), then emits live arrivals through `t0 + post_roll`, extending the window cleanly if re-triggered while active, and re-arms once `at > deadline`.
       - Enforces monotonic timestamps (`TimeWindowError::ClockRegression`) and zero wall-clock calls.
  2. Unit tests, async stream tests, zero-copy `Arc` pointer-identity test on `PreRoll`, and concise doctests/docs in `adapters/linqr-stream/README.md`.

### **Gate-M1 Verification (LinqR)**
- `cargo tree -p linqr -e normal` (sole direct dependency: `linqr-macros`)
- `cargo test --workspace --locked` (note 4 live-service tests may remain ignored)
- `cargo test --workspace --doc --locked`
- `cargo clippy --workspace --all-targets --locked -- -D warnings`
- Unmodified `s2` canary check against local `LinqR` (using temporary `.cargo/config.toml` that is **removed** before stopping): `cargo test -p s2-engine -p s2-media --locked`.
- Update [LEDGER.md](LEDGER.md) (`WP-M1.1`..`WP-M1.3` → `NEEDS_REVIEW`, `Gate-M1` → `READY`) and stop.

---

# Wave 2 — `s2-media` Modular Typed Media Graph (`E:\repo\github\sylin-org\s2`)

*Requires `Gate-M1` `DONE`. Uses local `LinqR` patch via gitignored `.cargo/config.toml` (until `LinqR` release bump) — do not commit `.cargo/config.toml`.*

## `WP-M2.1` — Zero-Copy Packet Types & Typed `MediaGraph` DAG IR (`crates/s2-media/src/graph/`)

- **Goal:** Define first-class `Queryable` zero-copy media packets and a statically validated, serializable `MediaGraph` DAG IR with strict sink slot contracts and edge-propagated policy ceilings.
- **Deliverables:**
  1. Create `crates/s2-media/src/graph/packets.rs`:
     - `AudioPacket` (`#[derive(Queryable)]` with `pts_us`, `sample_rate_hz`, `channels`, `rms_db`, `peak_db`, `speaking`, and `#[linqr(ignore)] pub pcm: Arc<[f32]>`), plus helper constructor computing RMS/peak dB cleanly from PCM blocks.
     - `VideoPacket` (`#[derive(Queryable)]` with `pts_us`, `width`, `height`, `motion`, `luma`, `keyframe_hint`, and `#[linqr(ignore)] pub rgb: Arc<[u8]>`).
  2. Create `crates/s2-media/src/graph/ir.rs`:
     - `NodeId`, `PortKind::{Video, Audio, Control}`, `PortRef { node: NodeId, port: &'static str }`.
     - `SourceNode` (ScreenCapture, FileImage, FileMedia exposing `.video` & `.audio`, LiveAudio playback/recording, ExternalControl).
     - `PassNode` (`Mix`, `Duck`, `Gain`, `Filter`, `PreRoll`, `Scale`, `Meter`).
     - `SinkNode` (`Mp4`, `Wav`, `Aac`, `Mp3`, `Mjpeg`, `Png`, `Spectrum`).
     - `MediaGraph { nodes, edges, take, within, hw, bitrate_kbps }` with **`MediaGraph::validate()`**:
       - Rejects cycles, unknown nodes/ports, port-type mismatches, and invalid sink slot counts (`Mp4`: `0..1 Video + 0..1 Audio`, ≥1 track; `Wav`/`Aac`/`Mp3`: strictly `1 Audio`; `Mjpeg`/`Png`: strictly `1 Video`).
       - Bundled A/V `FileMedia` auto-wires both `.video` and `.audio` unless an explicit override audio source replaces `.audio` or both wire into a `Mix`/`Duck` pass.
     - **`MediaGraph::policy_targets()`**: traverses ALL upstream edges — both **data AND control/sidechain edges** — returning the complete deduplicated policy targets so `s2-engine` enforces `min(ring(source_i))` across every data and control dependency!
  3. Unit tests covering valid graphs, bundled A/V override, cycle rejection, slot mismatch rejection, and sidechain policy propagation (`Local` mic sidechain clamping a `Mesh` music graph to `Local`).

## `WP-M2.2` — Composable `MediaPass` Operators (`mix`, click-free `duck`, `gain`, `filter`, `preroll`, `scale`)

- **Goal:** Implement every media transform as a clean, isolated, deterministically testable `Stream -> Stream` pass built on `linqr-stream` for declarative filtering/control/pre-roll and pure Rust DSP for buffer math.
- **Deliverables:**
  1. Create `crates/s2-media/src/graph/passes/`:
     - `mix.rs`: `MixPass` (`N AudioPacket -> 1 AudioPacket`) — channel/rate alignment, per-input linear gain, soft-clip protection.
     - `duck.rs`: `DuckPass` (`(AudioPacket, Control<bool | f32>) -> AudioPacket`) — attaches a `LinqR` control stream (e.g., `SustainedTracker` over track 2's `rms_db > threshold` via `linqr_stream::with_signal`) and applies **sample-accurate exponential attack/release gain smoothing** across every 48 kHz block so state flips never produce audible clicks!
     - `gain.rs`: `GainPass` (`AudioPacket -> AudioPacket`).
     - `filter.rs`: `FilterPass` — runs `linqr_stream::Feed::new(packets).query(rule)` directly on `VideoPacket` / `AudioPacket` streams with zero `Arc` payload copies!
     - `preroll.rs`: `PreRollPass` — wraps `linqr_stream::PreRoll` over `VideoPacket` / `AudioPacket` streams with bounded memory and deterministic flush on trigger.
     - `scale.rs`: `ScalePass` (`VideoPacket -> VideoPacket`, reusing `resize_rgb_aspect` / `rgb_to_gray`).
  2. Deterministic tests proving:
     - `DuckPass` smoothly ramps gain down to `floor_db` on sustained speech and smoothly releases when speech stops (zero step jumps > max per-sample delta).
     - `MixPass` sums 2 synthetic sine tracks accurately without NaN/overflow.
     - `FilterPass` preserves `Arc::ptr_eq` on passed-through frames.
     - `PreRollPass` stays silent while idle and flushes exact pre-roll + trigger + post-roll packets when triggered.

## `WP-M2.3` — Re-Architect `s2-media/src/pipeline/` onto `MediaGraph`

- **Goal:** Collapse the old flat `PipelineSpec` worker duplication onto **one** `MediaGraph` execution engine inside `s2-media`, eliminating hardcoded per-sink mixing and filter branches.
- **Deliverables:**
  1. Provide a clean `PipelineSpec::to_graph(&self) -> Result<MediaGraph, S2Error>` lowering so existing flat `PipelineSpec` calls lower directly into `MediaGraph` (single mechanism underneath — zero dual runtime!).
  2. Implement `MediaGraphRuntime` executing `Source -> Pass* -> Sink` cleanly with dumb typed sinks (`wav`, `aac`, `mp3`, `mp4`, `mjpeg`, `png`), demand-driven start on first subscriber, and clean teardown on last unsubscribe (reusing `linqr` `Router<T>` lifecycle semantics where applicable).
  3. Delete obsolete duplicate mixing/filter boilerplate from `pipeline/{audio,wav,file_mp4,video_mp4,image_worker}.rs`.
  4. Verify all existing `s2-media` tests + new graph/pass/duck/preroll end-to-end tests pass, and `s2-engine --no-default-features` remains 100% media-free.

### **Gate-M2 Verification (`s2`)**
- `cargo test -p s2-media --locked`
- `cargo test --workspace --locked` (with `RUST_TEST_THREADS=1`)
- `cargo test -p s2-engine --no-default-features --locked`
- `cargo test -p s2-engine --test architecture_boundaries --locked`
- `cargo test -p s2-engine --test verify_rules --locked`
- All 4 strict Clippy checks (workspace Windows, minimal engine, `x86_64-unknown-linux-musl`, `x86_64-unknown-freebsd`).
- Update [LEDGER.md](LEDGER.md) (`WP-M2.1`..`WP-M2.3` → `NEEDS_REVIEW`, `Gate-M2` → `READY`) and stop.

---

# Wave 3 — S² Parser Grammar, OS Reflexes, Introspection & Docs (`E:\repo\github\sylin-org\s2`)

## `WP-M3.1` — Pass Syntax, OS-Aware Sidechain Reflexes & `Queryable` Pipeline Introspection

- **Goal:** Expose modular media passes cleanly in S²'s shell-proof `watch` grammar, connect S² OS streams as control signals into media passes, and make active media pipelines `Queryable`.
- **Deliverables:**
  1. Extend `crates/s2-engine/src/linq_parser/pipeline_parse.rs` with crisp, shell-proof, zero-quote syntax lowering directly to `MediaGraph`:
     - Bundled A/V + explicit override: `watch clip.mkv + playback.samples as mp4` (or `override`)
     - Explicit mixing: `watch playback.samples + recording.samples mix as wav`
     - Sidechain ducking: `watch playback.samples duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db as wav`
     - Pre-roll DVR trigger: `watch display.capture preroll 5s when motion gt 0.15 as mp4`
     - OS-state control signal: e.g., `watch playback.samples duck by recording.active=true floor -12db as wav` or `watch display.capture gate by session.locked=false as mjpeg`
  2. Enforce full DAG policy authorization in `s2-engine` (testing explicitly that a `Mesh` caller is **denied** when a sidechain reads `Local`-only `recording.samples` or `session.locked`, while a `Local` caller succeeds!).
  3. Add `system.media.pipeline.inventory` (or clean `desktop` context node — update `s2-spec::context::desktop`, `docs/namespaces/MANIFEST.md`, and `architecture_boundaries.rs` in lockstep!) exposing active pipeline ID, sink format, node count, dropped frames, current duck gain dB, and subscriber count as a `Queryable` `Inventory`.

## `WP-M3.2` — Docs, Recipes & Full 3-OS Verification

- **Goal:** Document the modular media graph and LinqR stream plane cleanly and verify all builds and tests.
- **Deliverables:**
  1. Update `s2/docs/HOWTO.md`, `s2/docs/namespaces/MANIFEST.md`, `s2/docs/namespaces/USAGE.md`, and `s2/README.md` with concise, tested media pass/duck/preroll recipes.
  2. Run full verification suite:
     - `cargo test -p s2-media --locked`
     - `cargo test -p s2-engine --test architecture_boundaries --locked`
     - `cargo test --workspace --locked` (`RUST_TEST_THREADS=1`)
     - `cargo test -p s2-engine --no-default-features --locked`
     - `cargo test -p s2-engine --features history --locked history`
     - `cargo test -p s2-engine --test verify_rules --locked`
     - 4/4 strict Clippy (workspace, minimal engine, Linux musl, FreeBSD)
     - Relative Markdown link check (0 broken links)
  3. Keep `.cargo/config.toml` temporary patch noted clearly in [LEDGER.md](LEDGER.md) for Coordinator release sequencing (publish `LinqR` first, then update `s2` crates.io pin before tagging `S²:Prelude v0.4.0`).

### **Gate-M3** — Final Coordinator Sign-Off
Update [LEDGER.md](LEDGER.md) (`WP-M3.1`..`WP-M3.2` → `NEEDS_REVIEW`, `Gate-M3` → `READY`) and stop without committing, tagging, pushing, or publishing.
