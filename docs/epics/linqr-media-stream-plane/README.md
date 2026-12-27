# Epic: LinqR Stream Plane & Modular `s2-media` Graph (`linqr-media-stream-plane`)

- **Repositories:**
  - `E:\repo\github\sylin-org\LinqR` (`dev` @ `9f0b823`, `v0.3.0` → target `v0.3.1` / `v0.4.0`)
  - `E:\repo\github\sylin-org\s2` (`main` @ `df90754`, `v0.3.0` → target `S²:Prelude v0.4.0`)
- **Siblings:** `koi` (`v2.2.0`) is **read-only / untouched**.

---

## 1. Architectural Thesis: Data Plane vs. Control Plane

Media pipelines (`s2-media`) and typed query streams (`linqr-stream`) each have a clear strength:
- **Never force `LinqR` into what it isn't:** Zero PCM sample loops, zero FFT, zero pixel scaling, zero H.264/AAC/MP4 muxing, and zero new core dependencies ever enter `LinqR`. `linqr` core continues to depend solely on `linqr-macros`.
- **Make `LinqR` the native query, control, and routing plane for real-time streams:**
  - Video runs at 30–60 frames/sec; audio DSP runs in blocks (480–1,024 samples = 47–100 blocks/sec).
  - By carrying raw buffers (`Arc<[f32]>` / `Arc<[u8]>`) on `#[derive(Queryable)]` packet structs marked with **`#[linqr(ignore)]`** (a zero-overhead DX synonym for `#[linqr(skip)]`), `MemItem::into_out` moves the entire packet through `linqr_stream::Feed` **without copying, allocating, or touching the payload buffer**.
  - General-purpose `linqr-stream` primitives — **`with_signal`** (`O(1)` latest-state attachment, NOT an unbounded stream join) and **`PreRoll`** (bounded ring-buffer trigger) — plus existing `Feed`, `Window`, `Sustained`, `Router<T>`, and `Permit`/`Guard`/`Veil` turn LinqR into a native streaming plane for **any** binary/telemetry stream (media, network packets, ML tensors, crash blackboxes).
- **Make `s2-media` a modular, typed DAG (`Source -> Pass* -> Sink`):**
  - **Sinks stay dumb and strict:** `mp4` accepts strictly `(0..1 Video, 0..1 Audio)` with ≥1 track; `wav`/`aac`/`mp3` accept strictly `1 Audio`; `mjpeg`/`png` accept strictly `1 Video`. Sinks never hardcode N-way mixing or sidechain logic.
  - **Bundled sources expose typed output ports:** e.g. `clip.mkv` exposes `.video` + `.audio`. Wiring it directly fills both sink slots; wiring a second audio source either overrides `.audio` cleanly or routes both into a composable **Pass** (`mix`, `duck`).
  - **Passes are small, composable `Stream -> Stream` operators:** `mix`, click-free `duck` (with smooth per-sample exponential attack/release ramping driven by a `LinqR` control signal), `gain`, `gate`/`filter` (via `linqr_stream::Feed`), `preroll` (via `linqr_stream::PreRoll`), and `scale`.
  - **Policy flows through every DAG edge (including sidechains):** `min(ring(source_i))` across all data and control inputs — so a `Local` microphone driving a sidechain duck on a `Mesh` music track automatically clamps the output to `Local`.

---

## 2. Wave & Gate Map

| Wave | Repo | Work Packages | Goal | Gate |
| --- | --- | --- | --- | --- |
| **Wave 1** | `LinqR` only | `WP-M1.1`, `WP-M1.2`, `WP-M1.3` | `#[linqr(ignore)]` synonym + zero-copy `Arc` proof; `O(1)` `with_signal` combinator; bounded `PreRoll` ring-trigger in `linqr-stream` | **Gate-M1** |
| **Wave 2** | `s2` (`s2-media`) | `WP-M2.1`, `WP-M2.2`, `WP-M2.3` | Zero-copy `AudioPacket`/`VideoPacket` + `MediaGraph` DAG IR; composable passes (`mix`, click-free `duck`, `gain`, `gate`, `preroll`, `scale`); re-architect `s2-media/src/pipeline/` onto `MediaGraph` | **Gate-M2** |
| **Wave 3** | `s2` (+ docs) | `WP-M3.1`, `WP-M3.2` | Shell-proof pass/sidechain/preroll syntax, OS-aware reflexes, `Queryable` pipeline introspection, docs & 3-OS release verification | **Gate-M3** |

---

## 3. Worker Autonomy & Guardrails

- **Authorized without asking:** Safe adjacent edits inside the active wave's target repository (imports, test fixtures, module wiring, docs/doctests, temporary gitignored `.cargo/config.toml` for local `LinqR` canary/Wave 2 testing). Document adjacent edits in [LEDGER.md](LEDGER.md).
- **Hard stops (MUST pause and ask Coordinator):**
  1. Adding any media/DSP/codec dependency or media-specific concept to `LinqR`, or adding any direct dependency to `core/linqr` beyond `linqr-macros`.
  2. Modifying `koi` or modifying `s2` during Wave 1 (except an ephemeral canary `.cargo/config.toml` that must be removed before stopping at Gate-M1).
  3. Weakening `#![forbid(unsafe_code)]`, trust rings, `Permit`/`Guard`/`Veil`, redaction, or privacy ceilings (especially sidechain policy propagation!).
  4. Running `git commit`, `git tag`, `git push`, or `cargo publish`.
  5. Advancing past a Wave Gate before Coordinator sign-off.
