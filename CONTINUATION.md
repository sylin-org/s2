# S² (Semantic Substrate) — Agent Continuation & Handover Guide

> **Baseline:** `main` @ `aea4e1e`+ (with runtime safety lock & pencil rename UI)  
> **Status:** Core substrate, **Trustworthy Fleet Queries epic (S2-01..S2-05)**, **`system.console`**, **DPMS/lock diagnostics & `system.display.virtual`**, **Fleet Control Plane Wall**, **Web Console live ANSI Terminal Viewer**, **`get/set system.name`** (with inline Cards pencil UI), and **Forced `--read-only` vs Localhost-Only Runtime Safety Lock (`--locked`)** are all implemented, tested, and pushed.

Read **[`AGENTS.md`](AGENTS.md)** first — all invariants there are non-negotiable. This document captures exact project state, engineering discipline, hard-won cross-OS lessons, and the prioritized next queue so incoming agents can resume cleanly with zero drift.

---

## 1. Where the Project Stands

### Shipped & Verified Capabilities
1. **Core Substrate & Hot Codec (`s2-spec`, `s2-engine`, `s2-cli`, `s2-web`, `s2-mcp`):**
   - Load-once `linqr-codec` instance, Shell-Native LINQ across 9 domains (`host`, `memory`, `storage`, `devices`, `services`, `sockets`, `processes`, `metrics`, `capabilities`) + Tier-0 `system.*` namespaces (`audio`, `appearance`, `clock`, `clipboard`, `display`/`screen`, `console`/`tty`, `name`/`hostname`, `events`).
   - Zero-`protoc` binary wire formats (`json`, `ndjson`, `cbor`, `cbor-seq`, `protobuf`, `.proto3`) and demand-activated zero-idle streaming (`SSE`, `multipart/x-mixed-replace`, WAV, pure-Rust `fMP4` H.264/AAC hardware-first media pipelines).
   - Minimal 2-tool MCP (`s2_discover`, `s2_exec`) over both stdio (`s2 mcp`) and Streamable HTTP (`POST /mcp`).
   - Consent-driven OS-aware `s2 setup --check` / `--apply` and read-only `GET /api/this/setup` (never silently mutates declarative OS configs like NixOS).

2. **Closed Epic — Trustworthy Observations & Fleet Workload Recommendations (`docs/epics/trustworthy-fleet-queries.md`):**
   - **S2-01 (`1674f9b`):** 3-state `CardHealth` (`ok | attention | indeterminate`) + `ObservationCoverage` / `SourceObservation` (aligned with Koi `Coverage`); ablated `DoctorReport.healthy: bool`; unified `doctor`, `this`, `card`, HTTP, MCP, mDNS TXT (`cov=`), and Console.
   - **S2-02 (`ac1009f`):** Cross-platform cycle-safe `ServiceImpactPlan` (`immediate` vs `next_boot`, `confirmed` vs `potential`, `DependencyRelation`, explicit `CoverageState::Unavailable` on denied lookups) across systemd, OpenRC, runit, FreeBSD `rc.d`, and Windows SCM.
   - **S2-03 (`e4efe46`, Windows Schannel fix `98e633b`):** Separated discovered address, verified identity, `TransportAssurance`, `s2.endpoint` readiness, and `s2.doctor` host health; strict `KoiVerifiedTransport` using Koi `/v1/certmesh/web-root` CA PEM (zero `-k`, zero silent downgrade to ambient HTTP, `--ssl-no-revoke` strictly on `#[cfg(windows)]` for private CAs); server-side verified-identity enforcement for remote mutations in `s2-web`.
   - **S2-04 (`337dd3f`):** Comparable GPU memory provenance (`MemoryMeasurementKind::{direct_free, computed_from_usage, os_budget, capacity_only}` + `reserved_mb`/`os_budget_mb`/`available_measured` — missing DRM/DXGI usage never implies 100% free; NVIDIA reservations preserved), reconciled `describe`/`capabilities`/`setup --check`/`MachineCard`, versioned `VersionedWireQuery` (`v1`, HTTP `426` on mismatch), sound De Morgan `and`/`or`/`not` capability pruning, bounded concurrency (`8`), `FleetFailureKind` / `FleetPeerOutcome`, per-host vs global ordering/aggregation, and 5-surface query parity tests.
   - **S2-05 (`71a1eb3`):** Explainable, strictly read-only workload recommender (`s2 lan/all suitable inference|encoding|build ...`, standalone `s2 suitable ...`, 2-tool MCP `s2_exec`, `GET /api/lan/suitable`, Console Fleet panel) with per-device VRAM checks, fresh live evidence recheck, deterministic ranking + tie-breaker, unrelated warning preservation, and verified 6-peer synthetic CLI + MCP parity.

3. **Display, Text-Mode Console & Fleet Wall:**
   - **Text-Mode Console (`ca11d0e`):** Pure-Rust Linux `/dev/vcsa*` + `/dev/vcsu*` reader (UTF-32 Unicode + 16-color VGA attributes + cursor), `s2 console`, `s2 console/tty1`, `s2 console.vts`, `as text/plain`, `as text/x-ansi`, pure-Rust 5×7 bitmap `as image/png`, live diff-only `watch console` SSE stream, `priv-tty-console` in `s2 setup --check`, default `TrustRing::Local` + `Secret`. Honestly omitted on Windows and `Unsupported` on FreeBSD `vt(4)`.
   - **DPMS/Lock Diagnostics & `system.display.virtual` (`36f7b86`):** Linux `/sys/class/drm/card*-*/dpms` + `loginctl LockedHint` capture failure diagnosis; passive 0%-idle virtual display runtime probes (`weston`/`cage`/`sway`/`Xvfb` on Linux, WDDM IDD drivers on Windows).
   - **Fleet Control Plane Wall (`178852b`) & Web Console Live ANSI Viewer (`96b1036`):** `GET /api/lan/{target}/tile` (pixel → console → honest telemetry fallback enforcing `TrustRing::Local` & Koi HTTPS) + zero-`innerHTML` Web Console Fleet Wall, 6th Live tab Console card, per-host Console lens (local + remote), and Workbench rich ANSI terminal rendering.
   - **Host Naming (`54babf5`, UI `aea4e1e`) & Runtime Safety Lock:** `get system.name` & `set system.name <name>` (moniker: `hostname`) with strict RFC-1123 validation, inline pencil rename drawer on Cards panes, and a two-layer safety model: forced startup `--read-only` clamp (cannot be unlocked at runtime) vs live mode (`s2 serve` / `s2 serve --locked`) with localhost-only `PUT /api/policy {"locked": true|false}` and clickable top-bar `Locked (ro)` / `Live (rw)` toggle chip.

### Verified Test Baselines
- **Windows 11 x86_64:** `457 passed, 0 failed` (`cargo test --workspace -- --test-threads=1`), `0` Clippy warnings.
- **Linux x86_64 (native):** `363+ passed, 0 failed`, `0` Clippy warnings (`#[cfg(unix)]` included), static `x86_64-unknown-linux-musl` release binary builds cleanly (~`17 MiB`).
- **FreeBSD 15.2 x86_64 (native):** `363+ passed, 0 failed`, `0` Clippy warnings, native release binary builds cleanly (~`14 MiB`).
- **Web UI JS:** `node --check crates/s2-web/ui/app.js` passes; `0` `.innerHTML` occurrences; `0` external CDN links.

---

## 2. Non-Negotiable Engineering Discipline

1. **Memory Safety (`#![forbid(unsafe_code)]`):** Keep `#![forbid(unsafe_code)]` intact in `s2-spec`, `s2-engine`, `s2-fleet`, `s2-cli`, `s2-web`, `s2-adapter-linux`, and `s2-adapter-freebsd`. Isolate `unsafe` strictly inside Win32 FFI seams in `s2-adapter-windows`.
2. **Zero Dependency Bloat:** Prefer stdlib and focused pure-Rust helpers over third-party crates (especially for wire protocols, base64, PNG/fMP4/WAV muxing, and D-Bus).
3. **Fail Honest, Never Fabricate:** Never turn missing metrics into `0` or `100% free`, never swallow domain evaluation errors into healthy verdicts, and never pretend an OS has a capability it lacks (e.g. `system.console` on Windows or FreeBSD `vt(4)`).
4. **0% Idle Load:** All capture hubs, audio taps, event bridges, console watches, and Web Console auto-refresh/SSE streams MUST be demand-activated and tear down completely when the last subscriber disconnects.
5. **Strictest-Ring Privacy & Zero Downgrade:**
   - Default `TrustRing::Local`: `system.display.capture`, `system.display.preview`, `system.display.virtual`, `system.console`, `system.audio.devices.recording`, `system.file.read`, `system.clipboard` (`stream=Off`).
   - Verified Koi peers MUST use `KoiVerifiedTransport` (CA PEM from `/v1/certmesh/web-root`, strict TLS, zero `-k`, zero silent downgrade to ambient HTTP).
   - Live remote mutations require verified Koi mesh identity AND explicit policy authorization.
6. **Greenfield Cleanliness:** Ablate misaligned old shapes rather than accumulating legacy shims. Keep `s2-spec` as the single source of truth for contracts and pure decision logic.
7. **Zero Secrets / Zero Hardware PII in Git:** Never commit LAN IPs, usernames, SSH keys, tokens, serial numbers, or real desktop/audio captures.
8. **Zero `innerHTML` & Zero External CDN:** All DOM construction in `crates/s2-web/ui/` uses `el()` / `document.createElement` / `textContent` / CSS classes.

---

## 3. Operational & Testing Gotchas (Save Hours!)

- **Windows parallel test flake (`amfrt64.dll`):** Running `cargo test -p s2-adapter-windows` with parallel threads can occasionally hit an AMD AMF driver crash (`0xc0000005`) when two live Media Foundation H.264 tests run simultaneously. Always run:
  ```powershell
  cargo test --workspace -- --test-threads=1
  cargo clippy --workspace --all-targets --no-deps -- -D warnings
  ```
- **Linux-only Clippy lints (`#[cfg(unix)]` / `#[cfg(target_os = "linux")]`):** Windows Clippy does NOT compile Unix-gated blocks in `s2-adapter-linux`. Always run `cargo clippy --workspace --all-targets --no-deps -- -D warnings` on a native Linux host before building release `musl` binaries.
- **Sibling `LinqR` & `koi` checkouts:** `Cargo.toml` currently references sibling `../LinqR` path dependencies; `../koi` is a read-only wire-schema reference (`crates/koi-wire/src/schema.rs`, `crates/koi/src/surfaces/http.rs`).
- **Tar-streaming source to remote Linux/FreeBSD builders from Windows PowerShell:** PowerShell's native pipe can corrupt binary streams; wrap `git archive` pipes in `cmd /c`:
  ```powershell
  cmd /c "git archive HEAD crates Cargo.toml | ssh <builder-host> ""rm -rf ~/s2-build/s2/crates && tar -xf - -C ~/s2-build/s2 && ..."""
  ```
- **Remote daemon restarts over SSH (never hang OpenSSH!):**
  - **Linux (systemd / Void / NixOS / Pop!_OS / Bluefin):** Use `setsid` + closed fds (`>/tmp/s2-serve.log 2>&1 </dev/null &`) and `pkill -x s2` (never `pkill -f`!). On `fish` login shells, wrap in `sh -c '...'`.
  - **Alpine (BusyBox):** BusyBox lacks `pkill -x`; use `killall s2 2>/dev/null || true` + `setsid`.
  - **FreeBSD:** Use native `daemon -f -o /tmp/s2-serve.log ~/.local/bin/s2 serve --bind 0.0.0.0:7722 --read-only`.
- **Windows `curl.exe` + private Koi CA:** Windows `curl.exe` uses Schannel, which fails with error 60 against private CAs lacking public CRL/OCSP endpoints. `KoiVerifiedTransport` passes `--ssl-no-revoke` strictly on `#[cfg(windows)]` while keeping full `--cacert` + hostname + expiry verification.

---

## 4. Prioritized Next Queue

Work these in order unless the user directs otherwise:

1. **Audit Ubuntu 24.04.5 Server (user is installing it now):**
   - Follow [`docs/adapters/ADAPTER_PLAYBOOK.md`](docs/adapters/ADAPTER_PLAYBOOK.md).
   - Deploy the static `x86_64-unknown-linux-musl` release binary (`54babf5`+).
   - Verify `s2 doctor`, `s2 storage` (`snapd` squashfs loop mount filtering — ensure zero double-counting or false pressure), `s2 setup --check` (`ufw` detection + `priv-tty-console`), `s2 console.vts`, `s2 get system.name`, and fleet join.
   - Record Ubuntu-specific findings in [`docs/adapters/linux.md`](docs/adapters/linux.md) and [`docs/adapters/README.md`](docs/adapters/README.md).
2. **Roll Out `54babf5` Across the Remaining Fleet:**
   - Local Windows workstation and the Linux `musl` builder host already run `54babf5`; roll the fresh `17 MiB` `musl` binary out to the remaining Linux thin clients (Bluefin, Alpine, NixOS, Pop!_OS, Void) and rebuild/restart native FreeBSD so every host exposes `system.console`, `system.display.virtual`, `system.name`, and the live Web Console ANSI viewer.
   - Optionally test adding one headless Linux test user to the `tty` group (`sudo usermod -aG tty <user>`) and verifying live 16-color ANSI console tiles on the Web Console Fleet Wall and Live tab.
3. **Demand-Activated Virtual Display Lifecycle & PipeWire `ScreenCast` Portal:**
   - Currently `system.display.virtual` is a passive zero-idle readiness/status seam (`36f7b86`). Next step is opt-in demand-activated start/stop lifecycle for headless Linux compositors (`weston --backend=headless` / `cage` / `Xvfb`) with strict teardown on last subscriber disconnect, plus pure-Rust D-Bus PipeWire `ScreenCast` Portal capture on GNOME/KDE/COSMIC Wayland.
4. **FreeBSD Cold-Cache `service -e` Timeout Resilience:**
   - Under heavy disk/CPU load on low-power Celeron Wyse 5070 hardware, FreeBSD's `service -e` (`rcorder`) can occasionally exceed `5000ms` (honestly surfaced as `INDETERMINATE` by S2-01 — see FreeBSD Lesson #9). Raise `service -e` timeout modestly (e.g. `10s`) or cache `rcorder` topology with `/etc/rc.conf` + `/etc/rc.d` mtime invalidation.
5. **Productization & Next Epic (Longer-Term):**
   - Pin compatible `LinqR` revision, add GitHub Actions CI matrix (Windows + Linux + `musl` + FreeBSD) and release artifacts with SHA-256 checksums.
   - Split large modules (`crates/s2-web/src/lib.rs`, `crates/s2-engine/src/lib.rs`) along clean domain seams and unify duplicated stdio/HTTP MCP handlers.
   - Next epic: **Verified Agent Sessions** built on snapshots, diffs, and attributed mutation receipts.
   - **macOS adapter:** Intentionally parked until Apple Silicon test hardware or a contributor is available.

---

## 5. Quick Verification Commands

```powershell
# Full workspace tests (Windows — single-threaded for AMD AMF safety)
cargo test --workspace -- --test-threads=1

# Strict Clippy across all targets
cargo clippy --workspace --all-targets --no-deps -- -D warnings

# Web Console JS syntax & zero-innerHTML check
node --check crates/s2-web/ui/app.js
Select-String -Path crates/s2-web/ui/* -Pattern '\.innerHTML'

# Release builds
cargo build --release -p s2-cli
# On Linux builder host:
cargo build --release --target x86_64-unknown-linux-musl -p s2-cli
```

---

## 6. Key Reference Files
- [`AGENTS.md`](AGENTS.md) — Workspace crate map, invariants, verification gates
- [`docs/epics/trustworthy-fleet-queries.md`](docs/epics/trustworthy-fleet-queries.md) — Closed epic & full 3-OS handoff log
- [`docs/adapters/ADAPTER_PLAYBOOK.md`](docs/adapters/ADAPTER_PLAYBOOK.md) — Phased OS/distro audit & sub-adapter workflow
- [`docs/adapters/README.md`](docs/adapters/README.md) · [`linux.md`](docs/adapters/linux.md) · [`windows.md`](docs/adapters/windows.md) · [`freebsd.md`](docs/adapters/freebsd.md) — Per-OS real-silicon lessons ledger
- [`docs/HOWTO.md`](docs/HOWTO.md) · [`docs/QUICKSTART.md`](docs/QUICKSTART.md) · [`docs/CODEC.md`](docs/CODEC.md) — Operator & developer recipes
