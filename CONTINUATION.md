# S² (Semantic Substrate) — Agent Continuation & Handover Guide

Read [AGENTS.md](AGENTS.md) first. The [modernization ledger](docs/epics/s2-linqr-modernization/LEDGER.md)
tracks the S² and LinqR work packages, verification results and open upstream requests.

## 1. Where the Project Stands

### Where to change query behavior

- Start with [engine dispatch](crates/s2-engine/src/lib.rs) and the [HTTP routes](crates/s2-web/src/routes/mod.rs). The engine and web entry points delegate to smaller modules. [Platform adapters](crates/s2-engine/src/adapter/mod.rs) and [media pipelines](crates/s2-engine/src/pipeline/mod.rs) have separate module trees.
- Check the source grant and [ring permit](crates/s2-engine/src/permits.rs) before sharing data. Keep CLI, HTTP, typed namespaces, resource queries and both MCP transports aligned. Test discovery, masked output and denied predicates together. Query tracing must exclude rows and user input.
- Use [the codec](docs/CODEC.md) for aliases, enum and string handling, repeated filters and analytics. [Query execution](crates/s2-engine/src/query_exec.rs) handles bounded joins and cursor responses. [Fleet execution](crates/s2-engine/src/fleet_exec.rs) merges associative groups across peers and rejects incomplete inputs.
- For [watches](crates/s2-engine/src/watch.rs), exercise first and last subscriber teardown, lag recovery and silent changes to hidden fields. Drive `Feed::window` with `TimedInput::arrival` and `TimedInput::tick`. Use `linqr-fs` for image invalidation and opt-in policy reload.
- [History](crates/s2-engine/src/history.rs) is optional. Keep the default dependency graph free of SQLite. Test schema drift, shared retention, repeated IDs and live versus persisted permit behavior.
- The [rule proofs](crates/s2-engine/tests/verify_rules.rs) cover readiness, continuity and pre-refresh placement eligibility. `is_disjoint` separates blocked from ready and critical from stable. `implies` checks that the verified GPU tier requires verification. `is_satisfiable().materialize()` produces boundary witnesses. Compare `proposed.except(&current)` and its reverse to inspect gained and lost candidates. Keep `linqr/verify` in dev dependencies and preserve the JSON shape of `DoctorReport` and `WorkloadRecommendationReport`.

### Platform capabilities
1. **Core Substrate, Hot Codec & Single-Flow Pipeline (`s2-spec`, `s2-engine`, `s2-fleet`, `s2-cli`, `s2-web`):**
   - Load-once `linqr-codec` instance, Shell-Native LINQ across domains (`host`, `memory`, `storage`, `devices`, `services`, `sockets`, `processes`, `metrics`, `capabilities`) + Tier-0 `system.*` namespaces (`audio`, `appearance`, `clock`, `clipboard`, `display`/`screen`, `console`/`tty`, `name`/`hostname`, `power`, `session`, `substrate`, `packages`, `update`, `events`).
   - **Single-Flow Web API (`5cbcd52`):** Ablated 22+ duplicate bespoke REST routes (`-2,395` net lines). `s2-web` serves one unified surface: `/`, `/ui/*`, **`GET`/`POST /api/v1/s2`** (`GET` strictly reads/queries/`--dry-run`/blobs/streams with `405` CSRF guard on live mutations; `POST` handles mutations + `VersionedWireQuery`), `/api/v1/policy`, `/api/v1/tile/{target}`, `/api/v1/{koi,codec,proto}`, and `/mcp`. CLI, Web Console, Fleet client, and 2-tool MCP all ride the same canonical execution pipeline.
   - Zero-`protoc` binary wire formats (`json`, `ndjson`, `cbor`, `cbor-seq`, `protobuf`, `.proto3`) and demand-activated zero-idle streaming (`SSE`, `multipart/x-mixed-replace`, WAV, pure-Rust `fMP4` H.264/AAC hardware-first media pipelines).
   - Consent-driven OS-aware `s2 setup --check` / `--apply` (never silently mutates declarative OS configs like NixOS).

2. **Closed Epic — Trustworthy Observations & Fleet Workload Recommendations (`docs/epics/trustworthy-fleet-queries.md`):**
   - **S2-01..S2-05:** 3-state `CardHealth` + `ObservationCoverage`, cycle-safe `ServiceImpactPlan`, strict `KoiVerifiedTransport` (Certmesh CA PEM, zero `-k`, zero silent downgrade to ambient HTTP), comparable GPU memory provenance (`MemoryMeasurementKind`), versioned `VersionedWireQuery` (`v1`), De Morgan capability pruning, bounded fan-out concurrency (`8`), and strictly read-only workload recommender (`s2 fleet/all suitable inference|encoding|build ...`).

3. **Display, Text-Mode Console, Host Rename & Safety Lock:**
   - **Text-Mode Console (`ca11d0e`):** Pure-Rust Linux `/dev/vcsa*` + `/dev/vcsu*` reader (UTF-32 Unicode + 16-color VGA attributes + cursor), `s2 console`, `as text/plain`, `as text/x-ansi`, pure-Rust 5×7 bitmap `as image/png`, live diff-only `watch console` SSE stream, Web Console Fleet Wall tile fallback & Live ANSI Viewer. Honestly omitted on Windows and `Unsupported` on FreeBSD `vt(4)`.
   - **DPMS/Lock Diagnostics & `system.display.virtual` (`36f7b86`):** Linux DRM DPMS + `loginctl LockedHint` capture diagnosis; passive 0%-idle virtual display runtime probes.
   - **Host Naming & Runtime Safety Lock (`54babf5`, `aea4e1e`):** `get/set system.name` with inline Cards pencil drawer; forced startup `--read-only` clamp vs live mode (`s2 serve` / `s2 serve --locked`) with localhost-only `PUT /api/v1/policy` toggle.

4. **Slice 1 — Operator Lifecycle Surface & Per-Card `Operations` Pane (`5e25a2d`):**
   - `PolicyPosture::TrustedMeshOps` (`--posture mesh_ops`) enabling trusted-mesh operator actions while preserving strictest-ring privacy for screen/audio/clipboard/files.
   - `system.power.*` (`reboot`, `shutdown`, `suspend`, `cancel`, `wake`, `reboot_required`, `wol`, `wol.cache`), `system.session.*` (`session.uptime` distinct from `system.uptime`, `session.lock`), `system.substrate.*` (`substrate.uptime`, `substrate.restart`).
   - Native sub-adapters across Linux (`systemd`/`OpenRC`/`runit`), FreeBSD (`rc.d`), and Windows (SCM/Win32), plus per-card **Operations** sub-lens with 2-step inline confirm drawers, delay selector, pending countdown banner, WoL NIC table, and offline-peer Wake-on-LAN.

5. **Slice 2 — Canonical `fleet` Scope + `system.packages.*` + `system.update.*` (`a0c9d9f`, `561a963`, `4d056e9`):**
   - Canonical `fleet/<target>` scope (`s2 fleet/all ...`, alongside `lan/<target>`).
   - `PackageRecord` (`#[derive(Queryable)]`), `PackageManagerInfo`, `PackageParadigm::{Imperative, ImageAtomic, Declarative}`, `SystemUpdateStatus`, `UpdateJobSnapshot`, `FirmwareUpdateItem`, `UpdateScope`, single-flight async `UpdateJobManager`, and `s2 watch update` SSE stream.
   - Native 8-manager coverage: Linux (`apt`, strictly read-only `pacman`, `apk`, `xbps`, `rpm-ostree`, `flatpak`, honest declarative `nix`, `fwupdmgr` UEFI firmware updates, systemd auto-update timers), FreeBSD (`pkg` + `freebsd-update`), Windows (fast Win32 Uninstall registry, `winget`, Windows Update registry + async runner).
   - Web Console per-card **Packages** lens, live **System Updates & Firmware** panel in **Operations**, and **Fleet Update** drawer on `ALL LAN`.
   - Verified live across all **9 real-hardware hosts** (Windows 11, Ubuntu 24.04, Pop!_OS, CachyOS, Fedora Bluefin, NixOS, Void Linux, Alpine Linux, FreeBSD 15.2) running native unlocked elevated boot services with `--posture mesh_ops`.

6. **Local-Only 3-OS Release Build Pipeline (`scripts/build-release.ps1`):**
   - Builds three x86_64 targets by default on Windows using `rustup` and `rust-lld`, without Docker or a C compiler.
     - `dist/s2-windows-x86_64.exe` (`x86_64-pc-windows-msvc`)
     - `dist/s2-linux-x86_64-musl` (`x86_64-unknown-linux-musl`, static single binary)
     - `dist/s2-freebsd-x86_64` (`x86_64-unknown-freebsd`, linked against official cached FreeBSD base sysroot under `.build/freebsd-sysroot/` with pure-PowerShell CRT debug stripping)
   - Select `-Targets linux-i686` for 32-bit x86 Linux. This builds `dist/s2-linux-i686-musl` from `i686-unknown-linux-musl`.
   - `-Check` runs strict Clippy on the host workspace and each selected cross target. `dist/SHA256SUMS.txt` covers all artifacts present in `dist/`.

### Wave 4 code verification

The [recorded runs](docs/epics/s2-linqr-modernization/LEDGER.md) cover 653
workspace tests passed, one ignored Windows adapter test and no failures.
The engine passed 101 tests without defaults and 163 with history enabled.
The history filter selected eight tests. Four tests cover the rule proofs.
Strict Clippy and the Windows, Linux musl and FreeBSD release checks passed.

## 2. Non-Negotiable Engineering Discipline

1. **Memory Safety (`#![forbid(unsafe_code)]`):** Keep `#![forbid(unsafe_code)]` intact in every crate outside the isolated Win32 FFI seams in `s2-adapter-windows`.
2. **Zero Dependency Bloat:** Prefer stdlib and focused pure-Rust helpers over third-party crates.
3. **Fail Honest, Never Fabricate:** Never turn missing metrics into `0` or `100% free`, never swallow domain evaluation errors into healthy verdicts, and never pretend an OS has a capability it lacks.
4. **0% Idle Load:** All capture hubs, audio taps, event bridges, console watches, update polls, and Web Console streams MUST be demand-activated and tear down completely when the last subscriber disconnects.
5. **Strictest-Ring Privacy & Zero Downgrade:**
   - Default `TrustRing::Local`: `system.display.capture`, `system.display.preview`, `system.display.virtual`, `system.console`, `system.audio.devices.recording`, `system.file.read`, `system.clipboard` (`stream=Off`).
   - Verified Koi peers MUST use `KoiVerifiedTransport` (CA PEM from `/v1/certmesh/web-root`, strict TLS, zero `-k`, zero silent downgrade to ambient HTTP).
   - Live remote mutations require verified Koi mesh identity AND explicit policy authorization (`--posture mesh_ops` or explicit grants).
6. **Greenfield Cleanliness & Single-Flow Discipline:** Keep `/api/v1/s2` as the single execution pipeline — never add duplicate bespoke REST endpoints for capabilities that flow through `S2Engine::execute`. Keep `s2-spec` as the single source of truth for contracts.
7. **Zero Secrets / Zero Hardware PII in Git:** Never commit LAN IPs, usernames, SSH keys, tokens, serial numbers, or real desktop/audio captures.
8. **Zero `innerHTML` & Zero External CDN:** All DOM construction in `crates/s2-web/ui/` uses `el()` / `document.createElement` / `textContent` / CSS classes.
9. **Local / CI Builds Only — NEVER Compile on `test-*` or `stone-*` Hosts:** Build every OS binary locally via `.\scripts\build-release.ps1` (or in CI) and copy only compiled artifacts to test/fleet machines. Never stage source trees or run `cargo` on test or stone hosts.

---

## 3. Operational and testing notes

- **Windows parallel test flake (`amfrt64.dll`):** Running `cargo test -p s2-adapter-windows` with parallel threads can hit an AMD AMF driver crash (`0xc0000005`) when two live Media Foundation H.264 tests run concurrently. Always run `cargo test --workspace -- --test-threads=1`.
- **Cross-target Clippy locally on Windows:** `.\scripts\build-release.ps1 -Check` runs strict Clippy for `x86_64-unknown-linux-musl` and `x86_64-unknown-freebsd` directly on Windows, catching `#[cfg(unix)]` / Linux / FreeBSD lints before shipping!
- **Sibling `LinqR` & `koi` checkouts:** `Cargo.toml` currently references sibling `../LinqR` path dependencies; `../koi` is a read-only wire-schema reference.
- **PowerShell -> SSH script line endings:** Always strip `\r` (or write LF bytes) when piping inline shell scripts from Windows PowerShell to remote Unix hosts (`systemd` / `runit` / `OpenRC` treat trailing `\r` as part of unit names!).
- **Native boot service restarts on fleet hosts (deploying prebuilt artifacts only):**
  - **Windows:** Elevated interactive At-Logon Scheduled Task `S2Daemon` (Session 1 so DXGI + WASAPI stay active).
  - **Linux systemd (`ubuntu`, `popos`, `cachyos`, `bluefin`, `nixos`):** `sudo systemctl restart s2` (on Fedora Bluefin, run `sudo restorecon` after replacing `/usr/local/bin/s2`).
  - **Void Linux (`runit`):** `sudo sv restart s2`.
  - **Alpine Linux (`OpenRC`):** `sudo rc-service s2 restart`.
  - **FreeBSD (`rc.d`):** `sudo service s2 restart`.
- **Windows `curl.exe` + private Koi CA:** Windows `curl.exe` uses Schannel, which fails with error 60 against private CAs lacking public CRL/OCSP endpoints. `KoiVerifiedTransport` passes `--ssl-no-revoke` strictly on `#[cfg(windows)]` while keeping full `--cacert` + hostname + expiry verification.
- **Serde tagged-enum `"kind"` collision trap:** `S2Response` uses `#[serde(tag = "kind")]` — never give a flattened payload struct a serialized field named `"kind"` (use `#[serde(rename = "node_kind")]`, as on `NamespaceReadReport` and `NamespaceDescriptor`).

---

## 4. Prioritized Next Queue

Work these in order unless the user directs otherwise:

1. **Demand-Activated Virtual Display Lifecycle & PipeWire `ScreenCast` Portal:**
   - Currently `system.display.virtual` is a passive zero-idle readiness/status seam (`36f7b86`). Next step is opt-in demand-activated start/stop lifecycle for headless Linux compositors (`weston --backend=headless` / `cage` / `Xvfb`) with strict teardown on last subscriber disconnect, plus pure-Rust D-Bus PipeWire `ScreenCast` Portal capture on GNOME/KDE/COSMIC Wayland.
2. **Fleet Rollout Helper & GitHub Actions Release Matrix:**
   - Add a companion `scripts/deploy-fleet.ps1` (deploy-only: copies `dist/` artifacts and restarts native boot services — never compiles remotely) and a GitHub Actions CI/Release workflow matching `scripts/build-release.ps1` with `SHA256SUMS.txt`.
   - Pin a compatible `LinqR` revision so `s2` builds cleanly standalone outside a monorepo checkout.
3. **FreeBSD Cold-Cache `service -e` Timeout Resilience:**
   - Under heavy disk/CPU load on low-power Wyse 5070 hardware, FreeBSD's `service -e` (`rcorder`) can occasionally exceed `5000ms` (honestly surfaced as `INDETERMINATE` by S2-01). Raise timeout modestly (e.g. `10s`) or cache `rcorder` topology with `/etc/rc.conf` + `/etc/rc.d` mtime invalidation.
4. **Module Decomposition & Next Epic:**
   - Review remaining Web Console modules and duplicate transport dispatch. Keep the caller ring and read-only flag explicit across both MCP entry points.
   - Next epic: **Verified Agent Sessions** built on snapshots, diffs, and attributed mutation receipts.
   - **macOS adapter:** Intentionally parked until Apple Silicon test hardware or a contributor is available.

---

## 5. Quick Verification Commands

```powershell
# Engine feature isolation, proofs and history
cargo check -p s2-engine --no-default-features
cargo check -p s2-engine --no-default-features --features media
cargo check -p s2-engine --no-default-features --features fleet
cargo test -p s2-engine --no-default-features -- --test-threads=1
cargo test -p s2-engine --test verify_rules
cargo test -p s2-engine --features history -- --test-threads=1
cargo tree -p s2-cli -e normal

# Full workspace tests (Windows — single-threaded for AMD AMF safety)
cargo test --workspace -- --test-threads=1

# Strict Clippy across all targets
cargo clippy --workspace --all-targets --no-deps -- -D warnings

# Local 3-OS release build + cross-target Clippy (Windows, Linux musl, FreeBSD)
.\scripts\build-release.ps1 -Check

# Include optional 32-bit Linux alongside the three defaults
.\scripts\build-release.ps1 -Check -Targets windows,linux,freebsd,linux-i686

# Web Console JS syntax & zero-innerHTML check
node --check crates/s2-web/ui/app.js
Select-String -Path crates/s2-web/ui/* -Pattern '\.innerHTML'
```

---

## 6. Key Reference Files
- [`AGENTS.md`](AGENTS.md) — Workspace crate map, invariants (including local-only build rule), verification gates
- [`scripts/build-release.ps1`](scripts/build-release.ps1) — Local 3-OS release cross-compilation pipeline
- [`docs/epics/trustworthy-fleet-queries.md`](docs/epics/trustworthy-fleet-queries.md) — Closed epic & full 3-OS handoff log
- [`docs/adapters/ADAPTER_PLAYBOOK.md`](docs/adapters/ADAPTER_PLAYBOOK.md) — Phased OS/distro audit & sub-adapter workflow
- [`docs/adapters/README.md`](docs/adapters/README.md) · [`linux.md`](docs/adapters/linux.md) · [`windows.md`](docs/adapters/windows.md) · [`freebsd.md`](docs/adapters/freebsd.md) — Per-OS real-silicon lessons ledger
- [`docs/HOWTO.md`](docs/HOWTO.md) · [`docs/QUICKSTART.md`](docs/QUICKSTART.md) · [`docs/CODEC.md`](docs/CODEC.md) — Operator & developer recipes
