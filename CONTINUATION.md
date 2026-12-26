# S² (Semantic Substrate) — Agent Continuation & Handover Guide

Read [AGENTS.md](AGENTS.md) first. The [release ledger](docs/epics/s2-greenfield-ablation/LEDGER.md)
records package ownership, verification and outstanding LinqR requests. The
[modernization ledger](docs/epics/s2-linqr-modernization/LEDGER.md) covers the earlier migrations.

## 1. Where the project stands

Start with Rust 1.91 or newer and `cargo build --locked`. Cargo fetches LinqR
at `147a5e4`. To change both repositories together, follow the
[local patch instructions](CONTRIBUTING.md#local-linqr-development). Before a
release check, disable local patches and verify the Git source with `cargo tree -i linqr`.

### Where to change query behavior

| Task | Start here | What to check |
| --- | --- | --- |
| Add a queryable type | [Codec registry](crates/s2-engine/src/codec.rs) and [execution](crates/s2-engine/src/query_exec.rs) | Keep all 41 registered entities covered by `describe_tool_for_entity`. Verify aliases, source grants, masked output and denied predicates. |
| Change syntax | [Parser](crates/s2-engine/src/linq_parser/mod.rs), [shell syntax](crates/s2-engine/src/linq_parser/shell_sugar.rs) and [watch clauses](crates/s2-engine/src/linq_parser/watch_parse.rs) | Check [LinqR codec behavior](docs/CODEC.md) before adding a rewrite. Keep input literals and row values out of traces. |
| Change MCP | [Engine dispatcher](crates/s2-engine/src/mcp.rs), [stdio](crates/s2-cli/src/mcp.rs) and [HTTP](crates/s2-web/src/routes/mod.rs) | Keep tool definitions and dispatch in `s2-engine::mcp`. Compare `tools/list`, `s2_discover` and `s2_exec` with the same caller ring and read-only setting. |
| Change subscriptions | [Watch dispatch](crates/s2-engine/src/watch/mod.rs), [inventories](crates/s2-engine/src/watch/inventory.rs), [events](crates/s2-engine/src/watch/events.rs) and [media](crates/s2-engine/src/watch/media.rs) | Test the first subscription, last disconnect, lag and edits to hidden fields. Use explicit `TimedInput::arrival` and `TimedInput::tick` for window tests. |
| Change fleet behavior | [Fleet merges](crates/s2-engine/src/fleet_exec.rs) and [workload evaluation](crates/s2-spec/src/workload.rs) | Preserve refusal of incomplete merges. Check installed and available capacity separately. Keep unknown evidence distinct from zero. |
| Change CLI behavior | [Arguments](crates/s2-cli/src/args.rs), [execution](crates/s2-cli/src/exec.rs), [watch](crates/s2-cli/src/watch_cli.rs), [serve](crates/s2-cli/src/serve_cli.rs), [history](crates/s2-cli/src/history_cli.rs) and [rendering](crates/s2-cli/src/render/mod.rs) | Exercise human-readable output, JSON and streaming formats. Keep the default CLI free of SQLite. |

The [engine entry point](crates/s2-engine/src/lib.rs) delegates platform access to
[adapters](crates/s2-engine/src/adapter/mod.rs) and media composition to
[pipelines](crates/s2-engine/src/pipeline/mod.rs). Check the source grant before
sharing a poll. The typed Tier-0 inventories share `Router<T>` sampling while
each subscriber retains its own [permit](crates/s2-engine/src/permits.rs).
For schemas without declared keys, S² supplies an observation identity and
rejects duplicates. Reconnect after a lost baseline.

[History](crates/s2-engine/src/history.rs) is opt-in. Test schema drift, retention,
repeated IDs and live versus persisted permit behavior. Keep `linqr/verify` in
dev dependencies. The [proofs](crates/s2-engine/tests/verify_rules.rs) check
readiness, continuity, placement and capacity. Preserve the serialized shapes
of `DoctorReport` and `WorkloadRecommendationReport`.

### Platform capabilities

- [Resource names](docs/namespaces/USAGE.md) cover host telemetry, sessions, power, packages, updates, devices and desktop controls. Run `s2 setup --check` to inspect availability before suggesting a change.
- [HTTP queries](docs/HOWTO.md) use `GET /api/v1/s2` for reads, previews and streams. Live mutations require POST and appropriate grants. `POST /mcp` exposes the same engine through JSON-RPC.
- [Fleet queries](docs/epics/trustworthy-fleet-queries.md) report coverage, trust and peer failures. Keep the distinction between an unavailable observation and evidence of absence.
- [Display capture](docs/CODEC.md#display-cadence) uses on-demand encoders. Linux virtual consoles can provide text, ANSI, PNG or changed-line updates. Inspect `system.display.virtual` for passive display readiness.
- `linqr-fs` supplies file invalidation for watched images and optional policy reload. Keep the last valid policy after a malformed live edit.

### Release builds

The [CI workflow](.github/workflows/ci.yml) runs on branch pushes and pull
requests. It tests the workspace, minimal engine, history and rule proofs,
then runs strict Clippy for the host and the Linux musl and FreeBSD targets.

The [release workflow](.github/workflows/release.yml) runs on `v*` tag pushes.
It fetches locked dependencies, runs `.\scripts\build-release.ps1 -Check`
and rejects lockfile drift before publishing a GitHub release.

| Target | Release asset |
| --- | --- |
| Windows MSVC | `s2-windows-x86_64.exe` |
| Linux musl | `s2-linux-x86_64-musl` |
| FreeBSD | `s2-freebsd-x86_64` |

Before tagging, check the [release ledger](docs/epics/s2-greenfield-ablation/LEDGER.md)
for sign-off and run the [verification commands](#5-quick-verification-commands).
The script uses `rust-lld` for cross-linking and caches the FreeBSD base
sysroot under `.build/freebsd-sysroot/`. Use `-RefreshSysroot` to rebuild it.
Verify each binary against `dist/SHA256SUMS.txt`. The script hashes every
artifact already in `dist/`. The optional `-Targets linux-i686` builds
`s2-linux-i686-musl` locally. Tagged releases include only the three x86_64
binaries above and the checksum file.

### Standalone verification

The pinned build passed 663 workspace tests with one Windows adapter test
ignored. The minimal engine passed 114 tests, the history filter passed
eight, and five rule proofs passed. Strict Clippy and all three local release
builds passed. See the ledger for the tested revision and per-package counts.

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
9. **Build locally or in CI.** Check the remote OS and architecture before transferring the matching binary. Keep source trees and Cargo builds off fleet hosts.

---

## 3. Operational and testing notes

- **Windows parallel test flake (`amfrt64.dll`):** Running `cargo test -p s2-adapter-windows` with parallel threads can hit an AMD AMF driver crash (`0xc0000005`) when two live Media Foundation H.264 tests run concurrently. Always run `cargo test --workspace -- --test-threads=1`.
- **Cross-target Clippy locally on Windows:** `.\scripts\build-release.ps1 -Check` runs strict Clippy for `x86_64-unknown-linux-musl` and `x86_64-unknown-freebsd` directly on Windows, catching `#[cfg(unix)]` / Linux / FreeBSD lints before shipping!
- **PowerShell -> SSH script line endings:** Always strip `\r` (or write LF bytes) when piping inline shell scripts from Windows PowerShell to remote Unix hosts (`systemd` / `runit` / `OpenRC` treat trailing `\r` as part of unit names!).
- **Deployment.** Check which service manager owns the installed binary. Use the existing service name and restart only after verifying the artifact. Typical commands for a service named `s2` are `sudo systemctl restart s2` on systemd, `sudo sv restart s2` on runit, `sudo rc-service s2 restart` on OpenRC and `sudo service s2 restart` on FreeBSD. Restore the executable's SELinux context if the platform requires it. Windows desktop capture and audio need an interactive session.
- **Windows `curl.exe` + private Koi CA:** Windows `curl.exe` uses Schannel, which fails with error 60 against private CAs lacking public CRL/OCSP endpoints. `KoiVerifiedTransport` passes `--ssl-no-revoke` strictly on `#[cfg(windows)]` while keeping full `--cacert` + hostname + expiry verification.
- **Serde tagged-enum `"kind"` collision trap:** `S2Response` uses `#[serde(tag = "kind")]` — never give a flattened payload struct a serialized field named `"kind"` (use `#[serde(rename = "node_kind")]`, as on `NamespaceReadReport` and `NamespaceDescriptor`).

---

## 4. Prioritized Next Queue

Work these in order unless the user directs otherwise:

1. **Demand-Activated Virtual Display Lifecycle & PipeWire `ScreenCast` Portal:**
   - Currently `system.display.virtual` is a passive zero-idle readiness/status seam (`36f7b86`). Next step is opt-in demand-activated start/stop lifecycle for headless Linux compositors (`weston --backend=headless` / `cage` / `Xvfb`) with strict teardown on last subscriber disconnect, plus pure-Rust D-Bus PipeWire `ScreenCast` Portal capture on GNOME/KDE/COSMIC Wayland.
2. **Fleet rollout helper.** Consider a deploy-only script that checks the host architecture, verifies a release checksum, transfers the matching binary and restarts the native service.
3. **FreeBSD Cold-Cache `service -e` Timeout Resilience:**
   - Under heavy disk/CPU load on low-power Wyse 5070 hardware, FreeBSD's `service -e` (`rcorder`) can occasionally exceed `5000ms` (honestly surfaced as `INDETERMINATE` by S2-01). Raise timeout modestly (e.g. `10s`) or cache `rcorder` topology with `/etc/rc.conf` + `/etc/rc.d` mtime invalidation.
4. **Module Decomposition & Next Epic:**
   - Review the remaining Web Console modules. Keep transport-specific code separate from shared MCP authorization.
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
cargo test -p s2-engine --features history history -- --test-threads=1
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
