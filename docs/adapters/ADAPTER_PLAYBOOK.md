# Hardware and OS collaboration playbook

Operating systems, Linux distributions, desktop compositors, and hardware layouts vary widely. S² isolates those differences inside `crates/s2-adapter-*` so humans and agents get the same interface across machines.

Anyone on any machine (Alpine with OpenRC, NixOS with Hyprland, Fedora/Bluefin with GNOME, Arch/CachyOS with KDE Plasma 6, Pop!_OS with COSMIC, Void with `runit`, Ubuntu with X11, Debian headless, FreeBSD, macOS Apple Silicon, and others) can audit or contribute support for their setup using a coding agent (Antigravity, Claude Code, Codex, Cursor, Gemini CLI). See also [CONTRIBUTING.md](../../CONTRIBUTING.md) and [docs/adapters/README.md](./README.md) for current coverage and open contribution gaps.

## Quick start for users (copy-paste prompts)

Open your coding agent in a clone of `s2` on the target machine and pick one of two modes.

### Mode A: audit and report your setup (no code changes)
> *"Read `AGENTS.md` and `docs/adapters/ADAPTER_PLAYBOOK.md`, then run Phase 1 (Host Audit) and Phase 2 (Gap Classification) on this machine. Do not modify system state. Produce a sanitized Setup Compatibility Report I can open as a GitHub issue."*

### Mode B: audit, implement a sub-adapter, and prepare a PR
> *"Read `AGENTS.md` and `docs/adapters/ADAPTER_PLAYBOOK.md`. Run the full audit on this machine, implement any missing sub-adapter or OS quirk fix following S² invariants (`#![forbid(unsafe_code)]`, zero new crates, golden-fixture unit tests), record every real-hardware lesson in `docs/adapters/<os>.md`, and verify with `cargo test --workspace -- --test-threads=1` and `cargo clippy --workspace --all-targets --no-deps -- -D warnings`."*

## Phase 1: read-only host audit checklist (for agents)

Prerequisites: Rust `1.89+` (Edition 2024) and the sibling [LinqR](https://github.com/sylin-org/LinqR) repo cloned next to `s2` (`git clone https://github.com/sylin-org/LinqR.git ../LinqR`).

Build `s2` locally (`cargo build --release -p s2-cli`, or on Linux `x86_64-unknown-linux-musl` if building a portable static binary), then run these read-only checks and record pass, degrade, or fail for each row. Do not change user services, audio volume, wallpaper, clock, or clipboard without explicit user consent; use `--dry-run` for mutations.

### 1.1 Host profile and environment
Record the following (sanitizing personal hostnames and IPs before sharing):
- OS and distro (`/etc/os-release`, `uname -a`, `freebsd-version -kru`, or Windows `ver`)
- Init system (`systemd`, `OpenRC`, `runit`, `s6`, `rc.d`, `launchd`, Win32 SCM)
- Filesystem and storage layout (Btrfs subvolumes, ZFS, LVM/LUKS `dm-*`, `composefs`/`ostree` immutable root, GEOM, NVMe/SATA)
- GPU(s) and driver (AMD `amdgpu`, Intel `i915`/`xe`, NVIDIA proprietary/`nouveau`, Apple Silicon, virtual/headless)
- Display stack (Wayland compositor and session socket, X11, or headless TTY)
- Audio stack (PipeWire, PulseAudio, ALSA-only, FreeBSD OSS `/dev/sndstat`, WASAPI, CoreAudio, or none)
- Available helper tools (Linux: `ffmpeg`, `pactl`, `parec`, `wpctl`, `wl-paste`, `xclip`, `chronyc`, `timedatectl`, `kscreen-doctor`, `spectacle`, `hyprctl`, `wlr-randr`, `cosmic-randr`, `cosmic-screenshot`, `grim`, `gdbus`, `cjpeg`; FreeBSD: `sysctl`, `zpool`, `geom`, `pciconf`, `ifconfig`, `service`, `sockstat`, `mixer`, `pkg`, `freebsd-update`)

### 1.2 Core telemetry, packages, setup, and topology domains
Run each command and compare the output against ground truth, checking for double-counted mounts, missing VRAM, misclassified buses, or false anomalies:

```bash
s2 this
s2 doctor
s2 memory
s2 storage
s2 devices
s2 services take 5
s2 processes take 5
s2 sockets take 5
s2 metrics
s2 packages take 5
s2 setup --check
s2 capabilities
```

### 1.3 Capability namespaces and safe dry runs

Audit the installed surface with the commands below. For new public capabilities, follow the [namespace standard](../namespaces/STANDARD.md) and check the [runtime mappings](../namespaces/MANIFEST.md) before naming a platform-specific observation.

```bash
s2 clock
s2 appearance
s2 audio
s2 audio.devices
s2 clipboard.mime
s2 display.monitors
s2 screen.preview
s2 console.vts
s2 get system.name
s2 set system.name test-rename-01 --dry-run
s2 service <any-non-critical-service> restart --dry-run
```

> Daemon / SSH check (Linux): test `s2 display.monitors` and `s2 appearance` from a bare non-interactive shell where `WAYLAND_DISPLAY`, `DISPLAY`, and `DBUS_SESSION_BUS_ADDRESS` are unset. This confirms passive session-socket discovery works for background `s2 serve` daemons.

### 1.4 Binary wire outputs and live streams
```bash
# Zero-protoc binary outputs & .proto3 synthesis
s2 describe processes as proto
s2 memory as cbor | wc -c
s2 memory as protobuf | wc -c

# Live reactive streams (bounded with `take`)
s2 watch metrics every .5s take 2
s2 watch events every .5s take 1

# Graphical / audio hosts only (verify cleanly refused on headless hosts!)
s2 watch audio.spectrum every .1s take 3
s2 watch audio/playback as wav take 2 > /tmp/s2_test.wav
s2 watch screen.capture width=320 every .5s take 2 as mjpeg > /tmp/s2_test.mjpeg
s2 watch screen.capture width=640 every .5s + audio/playback as mp4 take 3 > /tmp/s2_test.mp4
ffprobe -v error -show_entries stream=codec_type,codec_name,width,height,sample_rate,channels -of compact /tmp/s2_test.mp4
rm -f /tmp/s2_test.wav /tmp/s2_test.mjpeg /tmp/s2_test.mp4
```

### 1.5 Trust-ring policy sanity check (when `s2 serve` is tested)
- Confirm `GET http://<lan-ip>:7722/api/v1/s2?c=watch%20display.capture%20as%20mp4` from another LAN machine returns `HTTP 403` (`policy_denied`, `required_ring: "local"`).
- Confirm `s2 serve` drops back to 0% idle CPU and GPU after all streams close.
- Confirm any temporary capture files are deleted cleanly with nothing left behind in `~/Pictures` or `/tmp`.

## Phase 2: classify every finding

Sort each discrepancy from Phase 1 into one of four buckets before writing code:

| Bucket | Example | Expected S² action |
| :--- | :--- | :--- |
| 1. Missing sub-adapter | Niri Wayland compositor, Sway-native `swaymsg` IPC, `s6` init, Linux ZFS pool dedup, FreeBSD X11/Wayland display and clipboard, ALSA-only audio, macOS IOKit/`launchd` | Add a probe-gated sub-adapter to the native-first fallback ladder |
| 2. OS lie or double-count | Btrfs subvolumes inflating capacity 7x, LVM `dm-0` hiding physical NVMe, companion `.1` GPU HDMI audio duplicating GPU warnings | Normalize accurately at the adapter seam and add a regression fixture |
| 3. Privilege or protocol boundary | GNOME 41+ `Shell.Screenshot` `AccessDenied`, unicast D-Bus `Request.Response`, unprivileged `/proc/<root-pid>/fd/*` `EACCES` | Use the sanctioned native protocol (such as single-connection Unix-socket D-Bus) or report the boundary honestly; never bypass permissions or emit fake zeros |
| 4. Honest hardware absence | Headless thin client or container with no audio card or display | Confirm `s2 capabilities` omits the capability and returns `capability_unavailable` with sibling hints (this is a pass, not a bug) |

## Phase 3: sub-adapter wiring map

Follow the existing sub-adapter boundaries instead of adding distro checks into a single function:

| Subsystem | Linux (`crates/s2-adapter-linux/src/`) | Windows (`crates/s2-adapter-windows/src/`) | FreeBSD (`crates/s2-adapter-freebsd/src/`) | New OS crate (e.g. macOS) |
| :--- | :--- | :--- | :--- | :--- |
| Cold identity and init detection | `identity.rs` (`InitSystem::detect`) | `identity.rs` | `identity.rs` | `crates/s2-adapter-<os>/src/identity.rs` |
| Host CPU, OS, and uptime | `host.rs` | `host.rs` | `host.rs` | `host.rs` |
| Memory and GPU VRAM | `memory.rs` (`/proc/meminfo`, DRM sysfs, `0x10de`-gated `nvidia-smi`) | `memory.rs` (DXGI + PDH) | `memory.rs` (`sysctl` + ZFS ARC) | `memory.rs` |
| Storage and bus resolution | `storage.rs` (dedup + `dm-*`/`md*` slaves) | `storage.rs` | `storage.rs` (ZFS pool dedup + `geom`) | `storage.rs` |
| Hardware topology and bottlenecks | `devices.rs` (PCIe/USB sysfs) | `devices.rs` (SetupAPI/CfgMgr32) | `devices.rs` (`pciconf` + `ifconfig`) | `devices.rs` |
| Services and dry-run blast radius | `services.rs` (`systemd`, `OpenRC`, `runit`) | `services.rs` (Win32 SCM) | `services.rs` (`rc.d` + `daemon(8)`) | `services.rs` |
| Processes, sockets, and metrics | `processes.rs`, `sockets.rs`, `metrics.rs` | `processes.rs`, `sockets.rs`, `metrics.rs` | `processes.rs`, `sockets.rs`, `metrics.rs` | `processes.rs`, `sockets.rs`, `metrics.rs` |
| Packages, operator lifecycle, and setup | `packages.rs`, `operator.rs`, `setup.rs` | `packages.rs`, `operator.rs`, `setup.rs` | `packages.rs`, `operator.rs`, `setup.rs` | `packages.rs`, `operator.rs`, `setup.rs` |
| Namespaces (`audio`, `clock`, `clipboard`, capability catalog) | `namespaces.rs` | `namespaces.rs`, `audio.rs` | `namespaces.rs` (OSS `/dev/sndstat` + `mixer`) | `namespaces.rs` |
| GUI / desktop sub-adapters and consoles | `desktop/` (`gnome.rs`, `kde.rs`, `cosmic.rs`, `hyprland.rs`, `wlroots.rs`, `x11.rs`, `headless.rs`, `dbus_portal.rs`) + `console.rs` (`/dev/vcsa*`+`/dev/vcsu*`) | `display.rs` (DXGI GPU + WIC + GDI) | TTY fallback (Xorg/Wayland open) | `desktop/` or `display.rs` |
| Media encoders and image decode | `media.rs` (`ffmpeg` / ImageMagick / pure-Rust PPM & PNG) | `media.rs` (Media Foundation + WIC) | *(open gap)* | `media.rs` |
| OS push event bus | `events.rs` (`pactl subscribe`) | `events.rs` (`IMMNotificationClient` + Registry) | *(open gap)* | `events.rs` |

### Adding a new Linux GUI or compositor (3 files)
To add a compositor such as Niri, Cinnamon, or Sway-native:
1. Create `crates/s2-adapter-linux/src/desktop/<name>.rs` implementing `LinuxDesktopAdapter` (`list_monitors`, `capture_rgb`, `read/set_theme`, `read/set_wallpaper`, `read/set_color`, plus golden-fixture unit tests).
2. Register the adapter and process priority in `crates/s2-adapter-linux/src/desktop/mod.rs`.
3. Add the corresponding `AppearanceBackend` variant, passive `/proc/<pid>/comm` inference (`infer_desktop_from_process_names`), and probe wiring in `crates/s2-adapter-linux/src/namespaces.rs`.

### Adding a new OS adapter crate (4 files)
To add a new OS such as macOS (`crates/s2-adapter-macos`):
1. Add the crate to `[workspace].members` in root `Cargo.toml` and implement `s2_engine::PlatformAdapter`.
2. Add a target-gated dependency in `crates/s2-cli/Cargo.toml` (for example `[target.'cfg(target_os = "macos")'.dependencies]`).
3. Wire `native_adapter()` and `ensure_supported_os()` in `crates/s2-cli/src/main.rs`.
4. Add unit tests that compile and run cross-platform (gate OS-specific stdlib calls under `#[cfg(...)]`).

### Sub-adapter design rules
1. Pure parser and thin live wrapper: keep parsing, normalization, command-arg building, and wire framing in pure deterministic functions taking `&str` or `&[u8]` so they can be tested on any OS without hardware.
2. Cross-platform compilation: `s2-adapter-linux` and `s2-adapter-freebsd` compile on Windows too for `cargo test --workspace`. Gate Unix-only imports (`std::os::unix::*`) under `#[cfg(unix)]` with a `#[cfg(not(unix))]` stub.
3. Bounded everything: every subprocess and socket read needs an explicit timeout and byte cap (`MAX_*_BYTES`) so a hung compositor or portal cannot block `s2`.
4. Native fast-path with fallback: prefer zero-subprocess or single-connection native protocols (`/proc`, `/sys`, pure-Rust Unix-socket D-Bus, DXGI GPU) before CLI tools, and degrade cleanly when optional tools are missing.

## Phase 4: golden fixtures, tests, and privacy rules

Every new sub-adapter or quirk fix must ship with regression tests built from sanitized golden fixtures captured from the real machine:

1. Capture the raw OS or tool output locally (such as `hyprctl monitors -j`, `kscreen-doctor -j`, `rc-status -a`, `/proc/mounts`, or a D-Bus binary payload).
2. Sanitize before pasting into a test fixture:
   - Replace personal hostnames, usernames, home paths, serial numbers, MAC/IP addresses, and monitor or device serials with generic placeholders (`test-host`, `/home/user`, `00000000`).
   - Never commit real screenshots, clipboard contents, audio samples, SSH keys, or credentials.
3. Add unit tests covering:
   - Happy path (real sanitized output from your machine)
   - Multi-item, multi-monitor, and edge cases (empty output, disconnected outputs, odd dimensions, malformed lines)
   - Headless or tool-absent graceful degradation (`capability_unavailable`)
4. Run the verification gates:
   ```bash
   # On Windows, pass --test-threads=1 (AMD AMF safety); safe to use on all OSes
   cargo test --workspace -- --test-threads=1
   cargo clippy --workspace --all-targets --no-deps -- -D warnings
   ```
   *(Linux and FreeBSD contributors do not need to run Windows-only `scripts/build-release.ps1` locally; CI handles multi-OS release verification.)*

## Phase 5: record the lesson and open the PR or issue

Record every hardware discovery in the Per-OS Adapter Lessons Ledger:
- Update [`docs/adapters/linux.md`](./linux.md), [`docs/adapters/windows.md`](./windows.md), [`docs/adapters/freebsd.md`](./freebsd.md), or create `docs/adapters/<os>.md`.
- Update the summary row in [`docs/adapters/README.md`](./README.md).
- Use the standard 5-field ledger entry:
  1. OS quirk / trap
  2. Observed live symptom *(concrete metrics from real hardware)*
  3. Adapter decision
  4. Capability handle
  5. Code and test anchor *(file paths, symbols, unit test names)*

### PR or issue setup compatibility report template

You can also select the Setup Compatibility Report issue template directly on GitHub (`.github/ISSUE_TEMPLATE/setup-compatibility-report.md`), or paste this sanitized block into a PR description:

```markdown
## Setup Compatibility Report
- **OS / Distro:** <e.g. Alpine 3.21 / NixOS 25.05 / macOS 15.3>
- **Kernel & Arch:** <e.g. Linux 6.12 x86_64 / Darwin arm64>
- **Init / Storage / GPU:** <e.g. OpenRC / ZFS / AMD RX 7800 XT>
- **Display & Audio Stack:** <e.g. Sway (Wayland) + PipeWire / Headless>
- **Build Target:** <e.g. x86_64-unknown-linux-musl (static)>

### Audit Scorecard
| Area | Status | Notes / Backend |
| :--- | :---: | :--- |
| Core (`this`, `doctor`, `memory`, `storage`, `devices`, `services`, `sockets`, `packages`, `setup`) | ✅ / ⚠️ / ❌ | |
| Controls (`clock`, `appearance`, `audio`, `clipboard`, `display.monitors`, `console`, `system.name`) | ✅ / ⚠️ / N/A | |
| Binary Wire (`cbor`, `protobuf`, `as proto`) | ✅ / ⚠️ / ❌ | |
| Live Streams (`events`, `metrics`, `audio.spectrum`, `screen.preview`, `mjpeg`, `mp4`) | ✅ / ⚠️ / N/A | |
| Daemon / Bare-SSH Env Discovery & `local`-Only Policy | ✅ / ⚠️ / N/A | |

### Lessons Added & Tests Run
- Ledger entry: `docs/adapters/<os>.md` (#N)
- `cargo test --workspace -- --test-threads=1`: PASS (N passed, 0 failed)
- `cargo clippy --workspace --all-targets --no-deps -- -D warnings`: PASS (0 warnings)
```
