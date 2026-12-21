# Agentic Hardware & OS Collaboration Playbook

Real operating systems, Linux distributions, desktop compositors, and hardware topologies vary wildly. S² absorbs that diversity once at the Adapter Seam (`crates/s2-adapter-*`) so every human and agent gets one uniform semantic plane everywhere.

This playbook lets **anyone on any machine** (Alpine + OpenRC, NixOS + Hyprland, Fedora/Bluefin + GNOME, Arch/CachyOS + KDE Plasma 6, Ubuntu + X11, Debian headless, macOS Apple Silicon, FreeBSD, etc.) collaborate their setup using their coding agent of choice (Antigravity, Claude Code, Codex, Cursor, Gemini CLI).

---

## Quick Start for Users (Copy-Paste Prompts)

Open your coding agent inside a clone of `s2` on your machine and pick one of two modes:

### Mode A — Audit & Report Your Setup (Zero Code Changes)
> *"Read `AGENTS.md` and `docs/adapters/ADAPTER_PLAYBOOK.md`, then run **Phase 1 (Host Audit)** and **Phase 2 (Gap Classification)** on this machine. Do not modify system state. Produce a sanitized Setup Compatibility Report I can open as a GitHub issue."*

### Mode B — Audit, Implement a Sub-Adapter & Prepare a PR
> *"Read `AGENTS.md` and `docs/adapters/ADAPTER_PLAYBOOK.md`. Run the full audit on this machine, implement any missing sub-adapter or OS quirk fix following S² invariants (`#![forbid(unsafe_code)]`, zero new crates, golden-fixture unit tests), record every real-hardware lesson in `docs/adapters/<os>.md`, and verify with `cargo test --workspace` and `cargo clippy --workspace --all-targets --no-deps -- -D warnings`."*

---

## Phase 1 — Zero-Risk Host Audit Checklist (For Agents)

Build or install `s2` locally (`cargo build --release -p s2-cli`, or on Linux `x86_64-unknown-linux-musl` if cross-testing), then run these **read-only** checks and record pass / degrade / fail for each row. **Never mutate user services, audio volume, wallpaper, clock, or clipboard without explicit user consent — use `--dry-run` for mutations.**

### 1.1 Host Profile & Environment
Capture (sanitizing personal hostnames/IPs before sharing):
- OS & distro (`/etc/os-release`, `uname -a`, or Windows `ver`)
- Init system (`systemd`, `OpenRC`, `runit`, `s6`, `launchd`, Win32 SCM)
- Filesystem & storage layout (Btrfs subvolumes, ZFS, LVM/LUKS `dm-*`, `composefs`/`ostree` immutable root, NVMe/SATA)
- GPU(s) & driver (AMD `amdgpu`, Intel `i915`/`xe`, NVIDIA proprietary/`nouveau`, Apple Silicon, virtual/headless)
- Display stack (Wayland compositor + session socket, X11, or headless TTY)
- Audio stack (PipeWire, PulseAudio, ALSA-only, WASAPI, CoreAudio, or none)
- Available helper tools (`ffmpeg`, `pactl`, `parec`, `wpctl`, `wl-paste`, `xclip`, `chronyc`, `timedatectl`, `kscreen-doctor`, `spectacle`, `hyprctl`, `wlr-randr`, `grim`, `gdbus`, `cjpeg`)

### 1.2 Core Telemetry & Topology Domains
Run each command and verify numbers against ground truth (watch for double-counted mounts, missing VRAM, misclassified buses, or false anomalies):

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
s2 capabilities
```

### 1.3 Tier-0 Namespaces & Safe Dry-Runs
```bash
s2 clock
s2 appearance
s2 audio
s2 audio.devices
s2 clipboard.mime
s2 display.monitors
s2 screen.preview
s2 service <any-non-critical-service> restart --dry-run
```

> **Daemon / SSH check (Linux):** Also test `s2 display.monitors` and `s2 appearance` from a bare non-interactive shell where `WAYLAND_DISPLAY`, `DISPLAY`, and `DBUS_SESSION_BUS_ADDRESS` are unset — verifying S²'s passive session-socket discovery works for background `s2 serve` daemons.

### 1.4 Binary Wire Outputs & Live Streams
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

### 1.5 Trust-Ring Policy Sanity Check (When `s2 serve` Is Tested)
- Confirm `GET http://<lan-ip>:7722/api/watch/display.capture?as=mp4` from another LAN machine returns **`HTTP 403`** (`policy_denied`, `required_ring: "local"`).
- Confirm `s2 serve` returns to **0% idle CPU/GPU** after all streams close.
- Confirm temporary capture files (if any) are deleted cleanly with zero clutter in `~/Pictures` or `/tmp`.

---

## Phase 2 — Classify Every Finding

Sort every discrepancy from Phase 1 into exactly one of four buckets before writing code:

| Bucket | Example | Expected S² Action |
| :--- | :--- | :--- |
| **1. Missing Sub-Adapter** | COSMIC / Sway / Niri Wayland compositor, `runit` / `s6` init, ZFS storage pools, ALSA-only audio, macOS IOKit/`launchd` | Add a clean, probe-gated sub-adapter into the native-first fallback ladder |
| **2. OS Lie / Double-Count** | Btrfs subvolumes inflating capacity 7×, LVM `dm-0` hiding physical NVMe, companion `.1` GPU HDMI audio duplicating GPU warnings | Normalize truthfully at the adapter seam and add a regression fixture |
| **3. Privilege / Protocol Boundary** | GNOME 41+ `Shell.Screenshot` `AccessDenied`, unicast D-Bus `Request.Response`, unprivileged `/proc/<root-pid>/fd/*` `EACCES` | Use the sanctioned native protocol (e.g., single-connection Unix-socket D-Bus) or report the boundary honestly — **never** bypass permissions or fabricate zeros |
| **4. Honest Hardware Absence** | Headless thin client / container with no audio card or display | Confirm `s2 capabilities` omits the capability and returns clean `capability_unavailable` with sibling hints (this is a **PASS**, not a bug!) |

---

## Phase 3 — Sub-Adapter Wiring Map

Follow S²'s composable sub-adapter boundaries rather than cramming distro checks into one function:

| Subsystem | Linux Anchor (`crates/s2-adapter-linux/src/`) | Windows Anchor (`crates/s2-adapter-windows/src/`) | New OS Crate (e.g. macOS / BSD) |
| :--- | :--- | :--- | :--- |
| Cold identity & init detection | `identity.rs` (`InitSystem::detect`) | `identity.rs` | `crates/s2-adapter-<os>/src/identity.rs` |
| Host CPU / OS / uptime | `host.rs` | `host.rs` | `host.rs` |
| Memory & GPU VRAM | `memory.rs` (`/proc/meminfo`, DRM sysfs, `0x10de`-gated `nvidia-smi`) | `memory.rs` (DXGI + PDH) | `memory.rs` |
| Storage & bus resolution | `storage.rs` (dedup + `dm-*`/`md*` slaves) | `storage.rs` | `storage.rs` |
| Hardware topology & bottlenecks | `devices.rs` (PCIe/USB sysfs) | `devices.rs` (SetupAPI/CfgMgr32) | `devices.rs` |
| Services & dry-run blast radius | `services.rs` (`systemd` + `OpenRC`) | `services.rs` (Win32 SCM) | `services.rs` |
| Processes & sockets | `processes.rs`, `sockets.rs` | `processes.rs`, `sockets.rs` | `processes.rs`, `sockets.rs` |
| Tier-0 namespaces (`audio`, `clock`, `clipboard`, capability catalog) | `namespaces.rs` | `namespaces.rs`, `audio.rs` | `namespaces.rs` |
| Independent GUI / Desktop Sub-Adapters (monitors, capture, appearance) | `desktop/` (`LinuxDesktopAdapter` trait: `gnome.rs`, `kde.rs`, `hyprland.rs`, `wlroots.rs`, `x11.rs`, `headless.rs`, `dbus_portal.rs`) | `display.rs` (DXGI GPU + WIC + GDI) | `desktop/` or `display.rs` |
| Media encoders & image decode | `media.rs` (`ffmpeg` / ImageMagick / pure-Rust PPM) | `media.rs` (Media Foundation + WIC) | `media.rs` |
| OS push event bus | `events.rs` (`pactl subscribe`) | `events.rs` (`IMMNotificationClient` + Registry) | `events.rs` |

> **Adding a new Linux GUI / Compositor (e.g., COSMIC, Niri, Xfce, Cinnamon):** Create **one** self-contained file `crates/s2-adapter-linux/src/desktop/<name>.rs` implementing `LinuxDesktopAdapter` (`list_monitors`, `capture_rgb`, `read/set_theme`, `read/set_wallpaper`, `read/set_color` + golden-fixture unit tests) and register it in `desktop/mod.rs` — zero edits required to any other desktop adapter!

### Sub-Adapter Design Rules
1. **Pure Parser + Thin Live Wrapper:** Keep all parsing, normalization, command-arg building, and wire framing in pure, deterministic functions that take `&str` / `&[u8]` so they are 100% testable on every OS without hardware.
2. **Cross-Platform Compilation:** `s2-adapter-linux` compiles on Windows too (for `cargo test --workspace`). Gate Unix-only imports (`std::os::unix::*`) under `#[cfg(unix)]` with a clean `#[cfg(not(unix))]` stub.
3. **Bounded Everything:** Every subprocess and socket read must have an explicit timeout and byte cap (`MAX_*_BYTES`). Never let a hung compositor or portal block `s2`.
4. **Native Fast-Path + Honest Fallback:** Prefer zero-subprocess or single-connection native protocols (e.g., `/proc`, `/sys`, pure-Rust Unix-socket D-Bus, DXGI GPU) before CLI tools, and gracefully degrade when optional tools are absent.

---

## Phase 4 — Golden Fixtures, Tests & Privacy Rules

Every new sub-adapter or quirk fix **must** ship with regression tests built from **sanitized golden fixtures** captured from the real machine:

1. Capture the raw OS/tool output locally (e.g., `hyprctl monitors -j`, `kscreen-doctor -j`, `rc-status -a`, `/proc/mounts`, D-Bus binary payload).
2. **Sanitize before pasting into a test fixture:**
   - Replace personal hostnames, usernames, home paths, serial numbers, MAC/IP addresses, and monitor/device serials with generic placeholders (`test-host`, `/home/user`, `00000000`).
   - **Never** commit real screenshots, clipboard contents, audio samples, SSH keys, or credentials.
3. Add unit tests covering:
   - Happy path (real sanitized output from your machine)
   - Multi-item / multi-monitor / edge cases (empty output, disconnected outputs, odd dimensions, malformed lines)
   - Headless / tool-absent graceful degradation (`capability_unavailable`)
4. Run both gates:
   ```bash
   cargo test --workspace
   cargo clippy --workspace --all-targets --no-deps -- -D warnings
   ```

---

## Phase 5 — Record the Lesson & Open the PR / Issue

Every real-silicon discovery gets recorded once in the **Per-OS Adapter Lessons Ledger**:
- Update [`docs/adapters/linux.md`](./linux.md), [`docs/adapters/windows.md`](./windows.md), or create `docs/adapters/<os>.md`.
- Update the summary row in [`docs/adapters/README.md`](./README.md).
- Use the standard 5-field ledger entry:
  1. **OS Quirk / Trap**
  2. **Observed Live Symptom** *(concrete metrics from real hardware)*
  3. **Adapter Decision**
  4. **Capability Handle**
  5. **Code & Test Anchor** *(file paths, symbols, unit test names)*

### PR / Issue Setup Compatibility Report Template

Include this sanitized block in your GitHub Issue or PR description so reviewers can verify coverage at a glance:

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
| Core (`this`, `doctor`, `memory`, `storage`, `devices`, `services`, `sockets`) | ✅ / ⚠️ / ❌ | |
| Tier-0 (`clock`, `appearance`, `audio`, `clipboard`, `display.monitors`) | ✅ / ⚠️ / N/A | |
| Binary Wire (`cbor`, `protobuf`, `as proto`) | ✅ / ⚠️ / ❌ | |
| Live Streams (`events`, `metrics`, `audio.spectrum`, `screen.preview`, `mjpeg`, `mp4`) | ✅ / ⚠️ / N/A | |
| Daemon / Bare-SSH Env Discovery & `local`-Only Policy | ✅ / ⚠️ / N/A | |

### Lessons Added & Tests Run
- Ledger entry: `docs/adapters/<os>.md` (#N)
- `cargo test --workspace`: PASS (N passed, 0 failed)
- `cargo clippy --workspace --all-targets --no-deps -- -D warnings`: PASS (0 warnings)
```
