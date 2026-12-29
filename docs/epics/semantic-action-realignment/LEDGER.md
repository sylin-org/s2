# S² Semantic Action Realignment — Execution Ledger

**Authoritative Spec:** [semantic-action-realignment.md](../../findings/semantic-action-realignment.md)\
**Repository** [sylin-org/s2](https://github.com/sylin-org/s2) on `main`
**Release policy** The Coordinator approved all four gates. GitHub Actions owns tagging and publication.

---

## Wave & Package Status

| Wave | Package | Scope | Status |
|---|---|---|---|
| **Wave 1** | `WP-SA0` | Upgrade S² workspace `linqr*` dependencies from `0.3.1` → `0.4.0` (crates.io) | `DONE` |
| **Wave 1** | `WP-SA1` | Catalog `ActionBinding` contracts, `power.policy.awake/restore`, `system.update.install`, unified discovery; delete `OperationSelector::Subcommand`, `CommitMode::PreviewByDefaultApply`, `discovery.rs` prefix hack | `DONE` |
| **Wave 1** | `WP-SA2` | 4-zone parser (`plan`/`do` router + Zone-3 `and`), `ActionInvoke` + `SelectAction`, `CommandPlan` admission, direct invocations, ablative deletion of `run`/`--dry-run`/`--apply` with corrective hints | `DONE` |
| **Gate-SA1** | — | Coordinator audit of Wave 1 (Catalog + 4-Zone Parser + Direct Actions) | `APPROVED` |
| **Wave 2** | `WP-SA3` | `select_exec.rs` coordinator, `SelectionActionReceipt`, `LinqR 0.4.0` `KeyedSelection` + `AllOrError(4_096)` + duplicate-key refusal, Reference Impl #1 (`suggestions where ... plan\|do install`), delete empty-IDs-means-all footgun | `DONE` |
| **Wave 2** | `WP-SA4` | Reference Impl #2 (`service.inventory where ... plan\|do <verb>`), per-item `and` chaining, per-key preflight, drift revalidation (`AuthorizedRule::matches`), dependency & self-protection | `DONE` |
| **Wave 2** | `WP-SA5` | Ablative UI (`s2-web/ui/app.js`), CLI setup/help/render, docs (`MANIFEST.md`, `STANDARD.md`, `HOWTO.md`), architecture guardrails, zero-stale-symbol audit | `DONE` |
| **Gate-SA2** | — | Coordinator audit of Wave 2 (Selections + Full Ablative Cutover) | `APPROVED` |
| **Wave 3** | `WP-SA6` | Candidate-pinned `updates where ... plan\|do install` (`SelectedPackageUpdatePlan` for APT + WUA; explicit `unsupported_backend` on non-proving managers) | `DONE` |
| **Gate-SA3** | — | Final Coordinator audit & release readiness | `APPROVED` |
| **Wave 4** | `WP-SA7` | Full Polish: zero `--*` query aliases, `s2 setup` `plan`/`do` alignment, Web Dashboard live audit & unified command discovery, Koi `LinqR 0.4.0` alignment | `DONE` |
| **Gate-SA4** | — | Coordinator audit of Full Polish Wave (S² + Koi) | `APPROVED` |

---

## Ablative Deletion Scorecard

| Retired Symbol / Mechanism | Target Wave | Status | Notes |
|---|---|---|---|
| `S2Command::NamespaceRun` & `parse_namespace_run` | Wave 1 (`WP-SA2`) | `REMOVED` | Replaced by `ActionInvoke` + `SelectAction` (`plan` / `do`) |
| `OperationSelector::Subcommand` | Wave 1 (`WP-SA1`) | `REMOVED` | Replaced by `power.policy plan\|do awake/restore` |
| `CommitMode::PreviewByDefaultApply` & `commit_preview()` | Wave 1 (`WP-SA1`/`SA2`) | `REMOVED` | Replaced by universal `plan` (preview) vs `do` (execute) |
| `is_dry_run_flag()` (`--dry-run`, `--apply`) in query grammar | Wave 1 (`WP-SA2`) | `REMOVED` | Replaced by `plan` / `do` with corrective parse hints |
| `system.update.apply` | Wave 1 (`WP-SA1`) | `REMOVED` | Renamed to `system.update.install` |
| `discovery.rs` `/k.*` prefix-scan hack | Wave 1 (`WP-SA1`) | `REMOVED` | Derived directly from `Catalog::bindings()` |
| `admission.rs` `preview()` `" --dry-run"` string surgery | Wave 1 (`WP-SA2`) | `REMOVED` | Typed `ActionMode::Plan` transformation |
| `suggestions.rs` empty-IDs = all-eligible fallback | Wave 2 (`WP-SA3`) | `REMOVED` | Explicit IDs or `suggestions where ... plan\|do install` |
| Legacy query emitters, including the 13 hardcoded `run ...` commands in the console | Wave 2 (`WP-SA5`) | `REMOVED` | Console, CLI, adapter setup hints and active guides use resource-bound actions. |
| Query output flag `--as` and equals spelling | Wave 3 | `REMOVED` | Use `as <format>` or `format=...` |
| Clipboard flag `--mime` and equals spelling | Wave 3 | `REMOVED` | Use `mime=<type>` or a positional MIME type |
| Blanket refusal of candidate-pinned selections | Wave 3 (`WP-SA6`) | `REMOVED` | Only providers with exact native proofs may execute |
| Semantic flag aliases | Wave 4 | `REMOVED` | Bare clauses with corrective parser diagnostics |
| Setup action and category switches | Wave 4 | `REMOVED` | Positional category with optional `plan` or `do` |

## Final LOC scorecard

Counts compare each wave to its incoming working tree, preserving earlier uncommitted work. The cumulative row compares the final Rust sources directly with the pre-Wave 1 snapshot. All rows include tests and exclude the ledger.

| Scope | Files changed | Added | Removed | Net |
|---|---:|---:|---:|---:|
| Wave 1 Rust | 80 | 1,823 | 860 | +963 |
| Wave 2 Rust | 33 | 1,688 | 227 | +1,461 |
| Wave 3 Rust | 30 | 805 | 86 | +719 |
| Wave 4 Rust | 31 | 546 | 517 | +29 |
| Cumulative Rust | 115 | 4,799 | 1,627 | +3,172 |
| Wave 4 console and Node tests | 4 | 454 | 86 | +368 |
| Wave 4 active guides | 6 | 21 | 21 | 0 |
| Wave 4 S² total | 41 | 1,021 | 624 | +397 |
| Wave 4 Koi including lockfile | 4 | 31 | 26 | +5 |
| Wave 3 native helpers and offline tests | 4 | 431 | 0 | +431 |
| Wave 3 active guides | 3 | 22 | 1 | +21 |
| Wave 3 all changes | 37 | 1,258 | 87 | +1,171 |

---

## Session Handoffs

### Gate-SA1 handoff

WP-SA0 through WP-SA2 are ready for coordinator review. The catalog has 170 resources, 24 action nodes and 30 bindings across 10 contexts. All 13 controls retain `set` and `plan set`. The seven Wave 1 deletion checks pass in Rust sources. The independent startup and setup flags remain outside the semantic grammar.

| Local verification | Passed | Failed | Ignored |
|---|---:|---:|---:|
| `cargo test --workspace` | 801 | 0 | 1 |
| `cargo test --workspace -- --test-threads=1` | 801 | 0 | 1 |
| Windows `koi_pipe::live_koi_pipe_identity` run separately with `--ignored --exact` | 1 | 0 | 0 |
| `cargo test -p s2-engine --no-default-features` | 172 | 0 | 0 |
| `cargo test -p s2-engine --features history` | 217 | 0 | 0 |
| `cargo test -p s2-engine --test architecture_boundaries` | 13 | 0 | 0 |
| `cargo test -p s2-spec` | 46 | 0 | 0 |

Strict Clippy passed with zero warnings across all workspace targets, both with and without `--no-deps`, and across engine targets with defaults disabled and history enabled. `scripts/build-release.ps1 -Check` passed for Windows x86_64, Linux musl (x86_64 and i686) and FreeBSD x86_64. Verified all four SHA-256 digests. Formatting, whitespace and normal-dependency checks passed.

- **WP-SA0** upgraded all seven direct LinqR dependencies to 0.4.0. `koi-wire` 2.2.0 still pulls 0.3.1 transitively. Koi predicates are constructed at its wire boundary. Snapshot identity stays stable across observations. The engine exercises `KeyedSelection`, `AllOrError` and `AuthorizedRule::matches`. SQLite 0.4 disallows clearing history as a live table and refuses a zero retention limit. The last-sample eviction uses a fixed table identifier inside the verified journal transaction. Eviction, subsequent append, rollback and schema drift tests pass.
- **WP-SA1** ties selection identity names to row members and generated field constants at compile time. A separate test compares them with LinqR's runtime wire schemas. Discovery separates declarations, provider support and caller grants. The catalog now owns the `suggestions` and `updates` monikers.
- **WP-SA2** verifies both modes for every binding, full preflight, ordered receipts, stop on failure, literal operands, dotted keys, media separation, typed fleet previews, global rejection, broker restrictions and HTTP GET 200/405. Live paths ran against fixtures with a deliberate wake cache miss to avoid UDP. Windows release smoke checks confirmed service, package and scoped update previews and both selection refusals.
- **Ablation** measured against the pre-wave working tree, including untracked modernization files. Across 80 Rust files, 1,823 lines were added and 860 removed (net +963, including tests). This excludes manifests, lockfile, guides and UI.
- **Boundary** Only manifest rows, fenced guide commands and one HTML preset consumed by Rust tests were migrated outside Rust and Cargo. Web Console JavaScript and the wider documentation cutover remain for WP-SA5. Filtered service and suggestion actions stop after admission pending WP-SA3/4. Candidate installs return `unsupported_backend` pending WP-SA6. Direct suggestion installs require explicit IDs. No fleet operations, sibling changes, commits or publication.

### Gate-SA2 handoff

WP-SA3 through WP-SA5 are ready for coordinator review. Gate-SA1 remains approved.

| Local verification | Passed | Failed | Ignored |
|---|---:|---:|---:|
| `cargo test --workspace` | 817 | 0 | 1 |
| `cargo test --workspace -- --test-threads=1` | 817 | 0 | 1 |
| Windows `koi_pipe::live_koi_pipe_identity` run separately with `--ignored --exact` | 1 | 0 | 0 |
| `cargo test -p s2-engine --no-default-features` | 185 | 0 | 0 |
| `cargo test -p s2-engine --features history` | 231 | 0 | 0 |
| `cargo test -p s2-cli --features history` | 66 | 0 | 0 |
| `cargo test -p s2-engine --test architecture_boundaries` | 15 | 0 | 0 |
| `node --test crates/s2-web/tests/console.test.js` | 5 | 0 | 0 |

- **WP-SA3** returns one typed envelope for zero, one or many matches. A complete empty set yields `no_change` with no dispatch. Suggestions require all three grants, compatible installable IDs and a fresh mapping before one deduplicated transaction. Readback preserves verified IDs even on partial success. Direct installs require IDs. Tests accept 4,096 matches and refuse 4,097.
- **LinqR 0.4.0** exposes `permit.answers(AllOrError { max_rows: SELECTION_COMPLETENESS_LIMIT }).with_key_columns(...).compile(...)`. Its keyed rule is private. The coordinator compiles the same authorized predicate through the same permit for fresh-row checks. S² validates unique source identities and orders selected keys.
- **WP-SA4** preflights every key and step, dependency conflicts and self-protection. Bulk stop, disable and restart cannot interrupt S² or Koi. Each service must still match at item entry. Each step rechecks identity and authority so a successful start can change status before enable. Drift, revocation or failure stops the sequence without retry and preserves earlier receipts and the unattempted tail.
- **WP-SA5** aligns CLI, console, setup guidance and public examples. Host bootstrap flags remain scoped to setup and startup management. The guide test parsed 349 examples across 17 guides. All 570 relative Markdown links resolved, including 255 in the active scan. No retired symbols or stale query emitters were found. `node --check crates/s2-web/ui/app.js`, formatting and whitespace checks passed.
- **Release** Strict Clippy passed with zero warnings across the workspace (with and without `--no-deps`), the engine feature variants and cross-targets. `scripts/build-release.ps1 -Check` built Windows x86_64, Linux musl x86_64 and i686, and FreeBSD x86_64 locally. All four SHA-256 digests matched `dist/SHA256SUMS.txt`. Windows smoke checks confirmed one service preview and two empty selections with zero attempts.
- **Delta** Against the pre-Wave 2 working tree, including untracked sources, 33 Rust files changed (+1,688 / −227, net +1,461 including tests). Console and JS tests changed by +135 / −90 and 12 guides by +63 / −30. The ledger is excluded.
- **Boundary** Live actions and remote peers were exercised through fixtures. No host mutations, fleet deployment, sibling edits, commits or publication. Candidate-pinned `updates` remain `unsupported_backend` pending WP-SA6.

### Gate-SA3 handoff

WP-SA6 is ready for coordinator review. Gate-SA1 and Gate-SA2 remain approved.

| Local verification | Passed | Failed | Ignored |
|---|---:|---:|---:|
| `cargo test --workspace` | 824 | 0 | 1 |
| `cargo test --workspace -- --test-threads=1` | 824 | 0 | 1 |
| Windows `koi_pipe::live_koi_pipe_identity` run separately with `--ignored --exact` | 1 | 0 | 0 |
| `cargo test -p s2-engine --no-default-features` | 192 | 0 | 0 |
| `cargo test -p s2-engine --features history` | 238 | 0 | 0 |
| `cargo test -p s2-cli --features history` | 66 | 0 | 0 |
| `cargo test -p s2-engine --test architecture_boundaries` | 16 | 0 | 0 |
| `node --test crates/s2-web/tests/console.test.js` | 5 | 0 | 0 |
| Offline APT candidate tests / existing security tests | 6 / 4 | 0 | 0 |
| Offline WUA candidate / security scripts | 1 / 1 | 0 | 0 |

- **Candidate identity and authority** The coordinator checks inventory, selected install and package upgrade grants before acquisition. It preserves tuple ordering and empty optional dimensions using JSON array keys. Invalid identities, mixed managers, missing versions, changes to the selection and drift in the installed or available versions fail closed. The native port has no broad upgrade fallback.
- **APT** The system python3-apt cache supplies architecture-qualified candidates. The helper compares trusted repository metadata and hashes, exact `apt-get -s` install and configuration sets, and the marked cache under the native lock before committing. Held, untrusted or additional changes block execution. Extra dependency pins are disclosed for review. The helper reopens the cache for readback. Reboot status stays unknown without positive evidence.
- **Windows** Pending software from the local WUA cache uses UpdateID, the explicit `not_installed` state, and revision. Plans include ordered bundled identities and reboot behavior. The helper verifies before download and again before installation, then checks per-update results and installed revisions. WinGet, apk, xbps, pacman, rpm-ostree, pkg, NixOS, Guix and Flatpak cannot use this install port.
- **Cutover** The CLI, codec, query parser and media routes use canonical output and MIME spelling. Both retired flags produced corrective errors in the Windows release executable. The guide test parsed 354 examples. All 571 relative links resolved, including 256 in the active scan. The retired-symbol and query-flag audit found zero stale matches. Node syntax, formatting and whitespace checks passed.
- **Builds** Strict Clippy passed with zero warnings for the workspace (with and without `--no-deps`), engine feature configurations and cross-targets. The local `scripts/build-release.ps1 -Check` built all four targets. Independent SHA-256 checks matched all four entries in `dist/SHA256SUMS.txt`.
- **Verification limits** Windows release `updates where manager=wua plan install` returned `no_change` with zero matches and attempts. The WinGet preview refused with `unsupported_backend`. Nonempty WUA plans, APT transactions and install paths were exercised offline. No live changes, fleet operations, sibling edits, commits, tags or publication. Stopped for coordinator sign-off.

### Gate-SA4 handoff

The Full Polish Wave keeps discovery on the same command path as every other S² query. The dashboard calls `GET /api/v1/s2?c=describe` and uses the same path for domain descriptions. Removed the stale loading message. There is no dedicated discovery endpoint, redirect or compatibility alias.

| Local verification | Passed | Failed | Ignored |
|---|---:|---:|---:|
| S² `cargo test --workspace` | 829 | 0 | 1 |
| S² `cargo test --workspace -- --test-threads=1` | 829 | 0 | 1 |
| Windows `koi_pipe::live_koi_pipe_identity` with `--ignored --exact` | 1 | 0 | 0 |
| `cargo test -p s2-engine --no-default-features` | 195 | 0 | 0 |
| `cargo test -p s2-engine --features history` | 241 | 0 | 0 |
| `cargo test -p s2-cli --features history` | 67 | 0 | 0 |
| `cargo test -p s2-engine --test architecture_boundaries` | 17 | 0 | 0 |
| `node --test crates/s2-web/tests/console.test.js` | 11 | 0 | 0 |
| Koi `cargo test -p koi-wire --no-default-features` | 3 | 0 | 0 |
| Koi `cargo test -p koi-wire --all-features` | 17 | 0 | 0 |
| Koi `cargo test --workspace` | 443 | 0 | 2 |

#### S² changes and evidence

- **Grammar** Removed 17 semantic flag aliases from the codec and parser paths. The architecture test rejects flag spellings with and without values. The Windows release returned corrective hints for all 17 clauses and all six retired setup options. Outer shell and daemon flags, installer behavior and the published `koi-wire` pin are unchanged.
- **Setup** Bare categories inspect readiness and offer eligible changes only on a terminal. `plan` never prompts. `do` runs needed automatic steps without a setup prompt and checks the result, including in JSON mode. Optional media codecs require explicit selection. The release smoke test caught a Windows mismatch where installed FFmpeg disappeared from suggestions but setup lacked installation evidence. Windows now checks the same PATH as the suggestion provider. Repeated `setup media plan media-codecs --json` reported satisfaction without installation.
- **Actions** Workbench, fleet and machine command reads and previews use GET. Live `do` and `set` use POST. Structured wire requests still require a JSON body. Confirmation drawers distinguish the two forms. Local read-only mode also constrains peer controls. Operations shows policy settings, checkpoints, warnings and blockers. Only a matching, unblocked change preview enables an apply button.
- **Packages** Suggested installs require the previewed IDs. Updates pin the manager, identity, installed version and candidate revision. The engine tests exercise APT and WUA version changes between plan and dispatch. The console requires an exact one-row plan with proof and no blockers. Other managers show `unsupported_backend` without offering a broad upgrade. Selection cards expose counts, drift messages, item outcomes, transaction dependencies, reboot evidence and readback.
- **Dashboard** Replaced platform-specific and streaming JSON presets. Dedicated console panels explain missing kernel console support and skip unusable probes. Removed duplicate inventory reads on lens selection. The Diff panel compares two in-memory snapshots on the same machine, including coverage and raw sections. File-backed semantic diff remains available in the CLI. Fixed overflow in the capability tags, update badges and Live header.

#### Dashboard verification

Headless Chrome drove the embedded Windows release over ephemeral loopback servers with Koi registration and mDNS disabled. The real browser runs used GET only. The audit exercised Cards, Live, Workbench, Connect, Ask, Settings and About. Cards covered Overview, Capabilities, Operations, Packages (All, Updates, Suggested), Controls, Console, Devices, Services, Processes, Sockets and Diff.

| Surface | Result |
|---|---|
| Read-only server | 72 HTTP 200 responses, including all 24 visible presets |
| Writable server | 53 HTTP 200 responses, including all five preview chips and both policy previews |
| Layout | 20 states at 1366 × 900 and 390 × 844 in each mode. No page overflow, empty preset output, failed requests, uncaught exceptions or console errors |
| Separate HTTP checks | 10 HTTP 200 responses for assets, discovery and previews. Six live commands over GET returned 405. All ten watch choices delivered SSE data |
| Synthetic browser checks | Confirmed preview gating, exact pinned versions and dependency display. Intercepted four POST requests for awake, restore, pinned APT install and explicit suggestion install before transmission |
| Native provider fixtures | Six offline APT candidate tests and four security tests passed. Both offline Windows Update scripts passed |

The generic `updates plan install` preset runs against APT in the engine test. On Windows the chip explicitly says Windows Update (WUA) and uses `updates where manager=wua plan install`. This machine had WinGet candidates only. An independent unscoped preview correctly returned HTTP 501 `unsupported_backend`. The scoped WUA and suggestion plans both returned `no_change`. Live power previews disclosed the host's blockers. Positive installation and policy transitions were verified with fixtures only. All temporary servers stopped. No policy, packages, power settings, or fleet services were changed.

#### Koi alignment

All six direct LinqR dependencies resolve to crates.io 0.4.0, with the matching macro crate in the lockfile. Keyed subscriptions now use the compiled selection's identity for deltas and consume the authorized answer directly for snapshot resets. A reproducible Windows debug stack overflow affected even `--version`. Argument parsing and tracing initialization now run on Koi's existing 8 MiB main worker. All six CLI codec tests passed. The two workspace ignores cover live Docker integration and explicit vector regeneration.

#### Release checks

Both repositories passed formatting, whitespace checks and strict workspace Clippy. S² also passed `--no-deps` and engine Clippy with default features disabled and history enabled. Node syntax passed. The guide test parsed 357 examples. All 571 relative links resolved, including 256 active links. The active audit found zero stale command emitters, retired symbols or semantic flag aliases. Native audio tool switches and installer flags remain outside the query grammar.

The final local `scripts/build-release.ps1 -Check` passed strict Clippy and release builds for Windows x86_64, Linux musl x86_64 and i686, and FreeBSD x86_64. All four SHA-256 hashes matched `dist/SHA256SUMS.txt`. Each artifact contains the final HTML, application script, stylesheet and two kit files byte for byte. The old discovery URL is absent from all four binaries.

**Gate-SA4 was approved.** At review time the published `koi-wire` 2.2.0 dependency still brought in LinqR 0.3.1 transitively.

### Coordinated release of S²:Prelude 0.6.0

Koi 2.3.1 was promoted through [PR 58](https://github.com/sylin-org/koi/pull/58) at `485bd005f1b417f8c3dc902793bc56c8175f50db`. The [release workflow](https://github.com/sylin-org/koi/actions/runs/52456038526) passed. Verified all eight native archives and the other 19 payloads against the SHA-256 manifest, all four crates on crates.io and the npm package before updating S².

The nine S² workspace crates now share version 0.6.0. Updating the published `koi-wire` dependency to 2.3.1 removed the remaining 0.3.1 entries for `linqr`, `linqr-wire` and `linqr-macros`. The locked inverse tree (`cargo tree --locked -i linqr`) has a single root, `linqr v0.4.0`. All ten LinqR packages resolve to 0.4.0. The no-default-features engine graph excludes SQLite, native TLS, media and `linqr-fs`.

After the version change both workspace runs passed 829 tests with one ignored. The Windows Koi pipe check passed separately. The minimal engine passed 195 tests, the history-enabled engine 241, the history-enabled CLI 67 and the architecture suite 17. All 11 Web Console tests, four npm launcher tests and 11 Python packaging tests passed. The staged publication manifests resolved all nine crate names at 0.6.0, including `sylin-s2`. Formatting, JavaScript syntax and strict workspace and cross-target Clippy passed. The local release check built all four targets and verified every SHA-256 digest. No deployment was performed.

### Fleet corrections in S² 0.6.1

Selected service actions bind the verb through the catalog once and keep each native identifier intact for dispatch and per-item authorization. Tests cover SCM names with spaces, Shepherd mount paths, policy denial and control characters. The CLI selector grammar and protected service checks remain in force.

Guix now exposes its system package profile and gives declarative guidance for package previews. Guix and NixOS media setup plans describe the required configuration change. Previewing these operations does not edit a system declaration or enable an imperative installer.

The Windows workspace run passed 833 tests with one live pipe test ignored by default. Formatting, strict workspace Clippy, cross-target Clippy and the four release builds passed. Deployment uses the separately published artifacts.
