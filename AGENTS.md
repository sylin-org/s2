# AGENTS.md — Working with Coding Agents in S²

This repository (`s2`, **Semantic Substrate**) is designed to be both **operated** and **extended** by coding agents alongside humans.

If a user asked you to **audit S² on their machine, report OS/hardware gaps, or implement a new OS/distro/compositor sub-adapter**, go straight to **[`docs/adapters/ADAPTER_PLAYBOOK.md`](docs/adapters/ADAPTER_PLAYBOOK.md)** and follow its phased workflow.

---

## Workspace Map

| Crate | Purpose | Safety & Dependency Rules |
| :--- | :--- | :--- |
| `crates/s2-spec` | Platform-agnostic Stage-1 atoms, capability & policy types including `CapabilityPolicy`, `PackageRecord`/`SystemUpdateStatus`, operator lifecycle contracts, `S2Error` | `#![forbid(unsafe_code)]`, minimal deps |
| `crates/s2-engine` | `S2Engine`, `SystemAdapter` trait, hot `linqr-codec` instance (`codec.rs`), `#[rules]` doctor audit, `WolCache`, `PowerActionScheduler`, `UpdateJobManager` | `#![forbid(unsafe_code)]`, optional media and history features |
| `crates/s2-media` | `DisplayCaptureHub`, `AudioTapHub`, pure-Rust `Fmp4Muxer`, `MediaPipelineHub` | `#![forbid(unsafe_code)]`, optional ffmpeg process support |
| `crates/s2-fleet` | Fleet discovery (`_s2._tcp.local.`), verified `KOI/2` member calls via `koi-wire` (no downgrade), bounded-concurrency fan-out (`fleet/*`, `lan/*`), workload recommender | `#![forbid(unsafe_code)]` |
| `crates/s2-adapter-linux` | Linux adapter & composable sub-adapters (`/proc`, `/sys`, `systemd`/`OpenRC`/`runit`, PipeWire/PulseAudio, modular `desktop/` GUI sub-adapters `gnome`/`kde`/`cosmic`/`hyprland`/`wlroots`/`x11`/`headless` + pure-Rust D-Bus v1 `desktop/dbus_portal.rs`, `/dev/vcsa*`+`/dev/vcsu*` console, `apt`/`pacman`/`apk`/`xbps`/`rpm-ostree`/`flatpak`/`nix`/`fwupdmgr`, operator lifecycle, `ffmpeg` media ladder) | `#![forbid(unsafe_code)]`, compiles on **both Linux & Windows** (gate Unix-only stdlib calls with `#[cfg(unix)]` so workspace tests run cross-platform) |
| `crates/s2-adapter-freebsd` | FreeBSD adapter (`sysctl`, ZFS ARC reclaimable memory, ZFS multi-dataset pool dedup + `geom`, `pciconf` + `ifconfig`, `rc.d` + `daemon(8)` child aggregation, `sockstat`, native OSS `/dev/sndstat` + `mixer`, `pkg` + `freebsd-update`, operator lifecycle) | `#![forbid(unsafe_code)]`, compiles & unit-tests cross-platform on Windows/Linux/FreeBSD |
| `crates/s2-adapter-windows` | Windows adapter (Win32 SCM, SetupAPI/CfgMgr32, DXGI Desktop Duplication + GPU `VideoProcessorBlt`, WIC, WASAPI, Media Foundation H.264/AAC, COM `IMMNotificationClient`, Uninstall registry/`winget`/Windows Update, operator lifecycle) | Isolated `unsafe` only inside Win32 FFI seams; safe wrappers everywhere else |
| `crates/s2-node` | Single-binary CLI (`s2`), Shell-Native LINQ (`fleet/*` / `lan/*`), NDJSON/MJPEG/MP4/WAV/CBOR/Protobuf streaming, `s2 serve`, `s2 launch`, stdio 2-tool MCP (`s2 mcp`) | `#![forbid(unsafe_code)]` |
| `crates/s2-web` | Single-flow local HTTP/SSE/Multipart/fMP4 server (`GET`/`POST /api/v1/s2`, `/api/v1/policy`, `/api/v1/tile/{target}`, `/api/v1/{koi,codec,proto}`, `POST /mcp`) + embedded zero-CDN Web Console (`crates/s2-web/ui/`) | `#![forbid(unsafe_code)]`, **zero external CDN links**, **zero `innerHTML`** |

---

## Non-Negotiable Engineering Invariants

1. **Memory Safety (`#![forbid(unsafe_code)]`):** Keep `#![forbid(unsafe_code)]` intact in every crate outside the isolated Win32 FFI modules in `s2-adapter-windows`. On Linux, prefer pure Rust over `/proc`, `/sys`, Unix domain sockets (like `dbus_portal`), or well-bounded subprocesses — never link C desktop libraries into `s2-adapter-linux`.
2. **Zero Dependency Bloat:** Do **not** add third-party crates when stdlib or a small focused Rust helper suffices (especially for wire protocols, parsers, or muxers).
3. **Fail Honest, Never Fabricate:** Never invent fake metrics, fake PIDs (`0`), or pretend a headless host has audio/displays. Report explicit boundaries (`capability_unavailable` with sibling hints, or omit unsupported capabilities cleanly from `s2 capabilities`).
4. **Best Performance & Compatibility Per OS:** Different OSes and compositors behave differently — build clean, composable **sub-adapters** (`Init`, `Compositor/Display`, `Audio`, `GPU`, `Clipboard`, `Media`) with an ordered native-first fallback ladder rather than forcing a lowest-common-denominator path.
5. **0% Idle Load:** Capture, audio tap, event bridges, and encoders must be **demand-activated** and tear down completely when the last subscriber disconnects.
6. **Strictest-Ring Privacy by Default:** `system.display.capture`, `system.display.preview`, `system.audio.devices.recording`, and `system.file.read` default to `TrustRing::Local`; `system.clipboard` defaults to `read=Local, stream=Off`. Composed multi-track pipelines must enforce `min(ring(source_i))`.
7. **Greenfield Discipline:** Do not introduce legacy aliases or compatibility shims for removed names.
8. **Zero Secrets / Zero Hardware PII in Git:** Sanitize hostnames, usernames, LAN IPs, serial numbers, tokens, and never commit real desktop screenshots or audio recordings.
9. **Local / CI Builds Only — Never Compile on `test-*` or `stone-*` Hosts:** Build every OS target locally on the developer workstation (via `scripts/build-release.ps1`) or in CI. Remote `test-*` and `stone-*` fleet machines are strictly deploy-and-test targets — never push source trees to them or run `cargo` on them.

---

### SteamOS deployment default

Follow the [SteamOS installation guide](docs/adapters/steamos.md). Check the persistent `/opt` mount and available space before transferring an upgrade. Stage machine executables and save verified rollback copies under `/opt/<tool>/`. Keep large binaries off the small `/var` partition and preserve service state and configuration in place.

## LinqR-first engineering standard

See [LinqR-native execution](docs/epics/linqr-native-execution.md). Before adding a parser, row loop, diff, cache, rule evaluator or time window, check the sibling LinqR examples and the corresponding crate. Prefer deleting a local implementation. Document a concrete semantic or cost gap if custom logic remains.

- S² owns observation, resource identity, evidence, trust rings, OS invalidations, cancellation and wire framing. LinqR owns generic questions, predicates, projection, grouping, keyed reconciliation and bounded windows. Keep domain judgments explainable. Unknown evidence stays unknown.
- Enforce source policy before acquisition and before sharing. Compile external input through a permit scoped to the authorized source. Use the same schema and budget for discovery and execution. An unrestricted row permit is appropriate only for an already authorized, fully visible row type. Never count inaccessible rows or share grants between callers.
- Compile once per subscription where possible. Use declared keys and complete, bounded snapshots for state. Reject duplicates and overflow, rebaseline after lost history. Apply event limits after reconciliation. Filter events after deriving them and preserve separate arrivals even when projections match.
- Prefer native invalidation followed by a fresh read. Bound fallback polling, buffering and concurrent work. Close sources on cancellation. Avoid per-frame query compilation, temporary row vectors and encoding excluded payloads.
- Prove changes with synthetic replay, negative authorization cases and a real entry point. Prefer a small upstream LinqR reproducer to a shadow API or permanent shim. No new always-on service to demonstrate an operator.

## Mandatory Verification Gates

Before finishing any change or opening a PR:

```powershell
# 1. Cross-platform workspace tests (single-threaded on Windows for AMD AMF safety)
cargo test --workspace -- --test-threads=1

# 2. Strict Clippy across all targets
cargo clippy --workspace --all-targets --no-deps -- -D warnings

# 3. Local 3-OS release build & cross-target Clippy (Windows + static Linux musl + FreeBSD)
.\scripts\build-release.ps1 -Check
```

`scripts/build-release.ps1` cross-compiles all three OS targets locally via `rustup` + `rust-lld` (zero Docker, zero C compiler, automatic cached FreeBSD base sysroot under `.build/freebsd-sysroot/`) and writes `dist/s2-windows-x86_64.exe`, `dist/s2-linux-x86_64-musl`, `dist/s2-freebsd-x86_64`, `dist/s2-linux-i686-musl`, and `dist/SHA256SUMS.txt`. For 32-bit x86 Linux alone, run `.\scripts\build-release.ps1 -Check -Targets linux-i686` to produce `dist/s2-linux-i686-musl`. Deploy only the compiled artifact matching the host OS and architecture to test/fleet hosts.

---

## Key References

- **[Agent Continuation & Handover Guide](CONTINUATION.md)** — Current shipped baseline, operational gotchas, prioritized next queue, and verification commands.
- **[Trustworthy observations and fleet workload recommendations](docs/epics/trustworthy-fleet-queries.md)** — Closed epic (S2-01..S2-05) with full 3-OS native verification log.
- **Collaborating a New Setup / OS / Sub-Adapter:** [`docs/adapters/ADAPTER_PLAYBOOK.md`](docs/adapters/ADAPTER_PLAYBOOK.md)
- **Per-OS Adapter Lessons Ledger:** [`docs/adapters/README.md`](docs/adapters/README.md) · [`docs/adapters/linux.md`](docs/adapters/linux.md) · [`docs/adapters/windows.md`](docs/adapters/windows.md) · [`docs/adapters/freebsd.md`](docs/adapters/freebsd.md)
- **Hot Query Codec & Binary Wire Outputs:** [`docs/CODEC.md`](docs/CODEC.md)
- **Quickstart & Practical Recipes:** [`docs/QUICKSTART.md`](docs/QUICKSTART.md) · [`docs/HOWTO.md`](docs/HOWTO.md)
