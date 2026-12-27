# Epic: Triad Hygiene, CI Hardening & Architecture Review (`triad-hygiene-hardening`)

- **Repositories:**
  - `E:\repo\github\sylin-org\LinqR` (`dev` @ `421edc9`, `v0.3.1`)
  - `E:\repo\github\sylin-org\koi` (`dev` @ `1c140951`, `v2.2.0`)
  - `E:\repo\github\sylin-org\s2` (`main` @ `f93e49c`, `v0.4.0`)
- **Coordinator:** Antigravity

---

## 1. Mission

After shipping `LinqR v0.3.1`, `Koi v2.2.0`, and `S²:Prelude v0.4.0`, this epic closes every remaining **CI determinism defect, test-isolation leak, stale workspace clutter, release-ergonomics papercut, and architectural hygiene gap** across all three repositories — with zero feature creep.

### Non-Negotiable Outcomes
1. **`cargo test --workspace --locked` passes 100% with DEFAULT parallel test threads** (zero `RUST_TEST_THREADS=1` crutch!) across `LinqR`, `koi`, and `s2`.
2. **Zero host `$HOME` / `~/.s2` / `~/.koi` mutation during unit or integration tests:** No test may read from or write to the real user home directory (`~/.s2/wol-cache.json`, `~/.s2/policy.json`, etc.).
3. **`LinqR` CI 100% green including all 5 standalone examples** (`examples/{artifact_watch,disk_monitor,eligibility,review_queue,tickets}`), plus a reusable check/sync script so example lockfiles can never drift again on future releases.
4. **`s2` & `koi` clean local working trees and zero stale snapshots:** Prune stale untracked scratch artifacts in `s2/.build/` (preserving ONLY `freebsd-sysroot/` and `freebsd-15.1-RELEASE-base.txz` required by `scripts/build-release.ps1`) and stale `dist/s2-linux-i686-musl` so `build-release.ps1 -Check` hashes strictly the 3 release assets.
5. **Architecture & Dead-Code Hygiene Review:** Audit all three repos for dead helpers, oversized/unfocused test or media files where a clean split clearly helps readability, stale version references, and release-check drift — without changing any public APIs or weakening any safety/security proof.

---

## 2. Wave & Gate Map

| Wave | Work Packages | Scope | Gate |
| --- | --- | --- | --- |
| **Wave 1** | `WP-H1.1`, `WP-H1.2`, `WP-H1.3` | Fix live `LinqR` example lockfiles + sync helper; fix `s2` parallel test isolation (`WolCache`, WASAPI lock, any `~/.s2` test leaks) + remove `RUST_TEST_THREADS=1` crutch; clean `s2/.build/` + `dist/` clutter | **Gate-H1** |
| **Wave 2** | `WP-H2.1`, `WP-H2.2` | Cross-triad architecture & hygiene audit (dead code, unused helpers, `koi` npm/packaging alignment, `s2-media` / doc hygiene, release checklist) + full parallel 3-repo verification | **Gate-H2** |

---

## 3. Worker Autonomy & Guardrails

- **Authorized without asking:** Safe fixes inside `LinqR`, `koi`, and `s2` scoped to the work packages below (test isolation, lockfile sync, build/release hygiene scripts, dead-code removal, doc version sync, untracked scratch cleanup in `s2/.build/` while preserving FreeBSD sysroot). Record all edits in [LEDGER.md](LEDGER.md).
- **Hard stops (MUST pause and ask Coordinator):**
  1. Breaking any public API, wire contract, CLI grammar, or `architecture_boundaries` / `verify_rules` / `verify_grants` invariant.
  2. Adding any new external crate dependency or touching `core/linqr`'s 1-dependency purity (`linqr-macros` only).
  3. Deleting `s2/.build/freebsd-sysroot` or `s2/.build/freebsd-15.1-RELEASE-base.txz` (needed for local FreeBSD cross-builds!).
  4. Running `git commit`, `git tag`, `git push`, `gh pr create`, or `cargo publish`. Stop cleanly at each Coordinator Gate.
