# Worker Prompt — Wave 3 (`linqr-media-stream-plane`)

Copy and paste the prompt below to start a worker agent on **Wave 3** (`WP-M3.1` → `WP-M3.2` in `s2`), stopping at **Gate-M3**.

---

```text
You are an implementation worker on Wave 3 (Final Wave) of the LinqR Stream Plane & Modular `s2-media` Graph epic (`linqr-media-stream-plane`) in `E:\repo\github\sylin-org\s2`.

## Read First
1. `E:\repo\github\sylin-org\s2\docs\epics\linqr-media-stream-plane\README.md`
2. `E:\repo\github\sylin-org\s2\docs\epics\linqr-media-stream-plane\WORK_PACKAGES.md` (Wave 3 section)
3. `E:\repo\github\sylin-org\s2\docs\epics\linqr-media-stream-plane\LEDGER.md` (`Gate-M2` is `DONE`; Wave 3 is `READY`)

## Your Assignment — Wave 3 Only (Pass Syntax, OS Reflexes, Pipeline Introspection & Docs)
Expose the new `MediaGraph` + `LinqR` stream plane cleanly through S²'s zero-quote CLI/HTTP grammar, OS-aware sidechain reflexes, `Queryable` pipeline introspection, and documentation:

1. `WP-M3.1` — Shell-Proof Pass Syntax, OS-Aware Sidechain Reflexes & `Queryable` Pipeline Introspection:
   - Extend `crates/s2-engine/src/linq_parser/pipeline_parse.rs` with clean, shell-proof, zero-quote syntax lowering directly to `MediaGraph` (zero dual execution path!):
     - Bundled A/V + explicit override: `watch clip.mkv + playback.samples as mp4` (or explicit `override` / track drop)
     - Explicit audio mix: `watch playback.samples + recording.samples mix as wav`
     - Sidechain ducking: `watch playback.samples duck by recording.samples where rms_db gt -28 sustained 80ms floor -14db as wav` (with sensible defaults for `attack`/`release`/`floor`)
     - Pre-roll DVR trigger: `watch display.capture preroll 5s when motion gt 0.15 as mp4` (with optional `postroll <dur>`)
     - OS-state control signal: e.g. `watch playback.samples duck by recording.active=true floor -12db as wav` and `watch display.capture gate by session.locked=false as mjpeg` (wiring live S² OS state observations into `ExternalControl` / `with_signal` cleanly!).
   - Enforce full DAG policy authorization in `s2-engine`: add explicit integration tests proving a `Mesh` caller is **denied** when a sidechain reads `Local`-only `recording.samples` or `session.locked` (even if the primary track is `Mesh`-readable!), while a `Local` caller succeeds.
   - Add a `Queryable` active media pipeline introspection inventory cleanly under the `desktop` bounded context (keep zero moniker/path collisions — e.g. `system.media.pipeline` / `system.media.pipeline.inventory` OR `system.display`/`desktop` child per `Catalog` rules; remember to keep `Catalog`'s compile-time `assert!(count == 10)` nested-moniker invariant intact and update `docs/namespaces/MANIFEST.md` in lockstep so `published_manifest_matches_the_catalog` in `architecture_boundaries.rs` stays 100% green!). Expose active pipeline ID, sink format, node count, dropped frames, current duck gain dB, and subscriber count. (When built with `--no-default-features`, report cleanly as unavailable/empty without breaking `architecture_boundaries`!)

2. `WP-M3.2` — Docs, Recipes & Full 3-OS Verification:
   - Update `s2/docs/HOWTO.md`, `s2/docs/namespaces/MANIFEST.md`, `s2/docs/namespaces/USAGE.md`, and `s2/README.md` with crisp, human-toned, tested media pass / sidechain duck / pre-roll / OS-reflex recipes (keep 0 stale commands and 0 broken relative Markdown links).
   - Keep the gitignored `.cargo/config.toml` sibling patch active for Gate-M3 review (Coordinator will publish `LinqR` to crates.io and switch `s2` back to crates.io pins at release time).

## Autonomy & Guardrails
- You have leeway for safe adjacent edits inside `E:\repo\github\sylin-org\s2` (parser, engine, spec `desktop` context, web/CLI rendering of the new pipeline inventory, docs, tests). Document adjacent edits in the ledger handoff.
- HARD STOPS:
  - Do NOT modify `LinqR` or `koi`, and do NOT add any new external crate dependencies.
  - Do NOT weaken `#![forbid(unsafe_code)]`, trust rings, `Permit`/`Guard`/`Veil`, redaction, sidechain privacy propagation, or `architecture_boundaries` invariants.
  - Do NOT run `git commit`, `git tag`, `git push`, or `cargo publish`. Stop cleanly at **Gate-M3**.

## Required Verification Before Stopping at Gate-M3
Run in `E:\repo\github\sylin-org\s2` (use `RUST_TEST_THREADS=1` for full workspace runs) and report exact counts:
- `cargo test -p s2-media --locked`
- `cargo test -p s2-engine --test architecture_boundaries --locked`
- `cargo test --workspace --locked`
- `cargo test -p s2-cli --features history --locked`
- `cargo test -p s2-engine --no-default-features --locked`
- `cargo test -p s2-engine --features history --locked history`
- `cargo test -p s2-engine --test verify_rules --locked`
- `cargo clippy --workspace --all-targets --locked -- -D warnings`
- `cargo clippy -p s2-engine --no-default-features --all-targets --locked -- -D warnings`
- `cargo clippy -p s2-cli --target x86_64-unknown-linux-musl --locked -- -D warnings`
- `cargo clippy -p s2-cli --target x86_64-unknown-freebsd --locked -- -D warnings`
- `.\scripts\build-release.ps1 -Check` (Windows x64, Linux x86_64 musl, FreeBSD x86_64 + SHA256SUMS verification)
- Relative Markdown link check + stale-command scan across public docs (0 broken links, 0 stale commands)

Update `docs/epics/linqr-media-stream-plane/LEDGER.md` marking `WP-M3.1`..`WP-M3.2` as `NEEDS_REVIEW` and `Gate-M3` as `READY`, fill in the `Final (Gate-M3)` column, append your session handoff, and report back cleanly for final Coordinator review.
```
