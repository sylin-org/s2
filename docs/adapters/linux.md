# Linux Adapter Lessons Learned & Capability Decisions (`s2-adapter-linux`)

**Adapter ID:** `linux/procfs+sysfs+<systemd|openrc|runit>`  
**Verified Silicon Targets:**
- `test-01` — CachyOS desktop, `systemd`, KDE Plasma 6 (Wayland), PipeWire, Btrfs 7-subvolume root (`/dev/sda2`), NVIDIA GeForce RTX 3050 (8 GiB), GLIBC 2.44
- `bluefin` — Bluefin 44 (Fedora Silverblue Atomic / immutable `composefs`), `systemd`, GNOME Wayland (`Gateway 2000 22" 1920x1080@60`), PipeWire, `wl-clipboard`, `chronyc`, `ffmpeg`
- `test-03` — Alpine Linux v3.24, `OpenRC` (`supervise-daemon`), KDE Plasma 6 (Wayland, `HDMI-A-1 1920x1080@60`), `dbus-run-session`, BusyBox `ntpd`, `musl` (zero `ffmpeg`/ImageMagick)
- `test-nixos` — NixOS 26.11 (Zokor), non-FHS `/nix/store` bind mount + `/etc/zoneinfo`, `systemd 262.2` + `dbus-broker` + `systemd-timesyncd`, declarative default-deny `firewall.service`, Wyse 5070 Pentium J5005, headless (`No Desktop`)
- `test-popos` — Pop!_OS 24.04 LTS, System76 COSMIC Wayland (`cosmic-comp`, `cosmic-randr`, `cosmic-screenshot`, layered RON `cosmic-config`), PipeWire/WirePlumber, Wyse 5070 Pentium J5005, zero `ffmpeg`, Koi mesh (`https://s2.test-popos.internal`)
- `void` (`test-void`) — Void Linux, `runit` (`runsvdir`/`runsv`, `0700 root:root` supervise dirs), Xfce/X11 (`DP-2 1366x768@60`), PipeWire/Pulse, `chronyd`, `ffmpeg`, Wyse 5070 Pentium J5005
- `stone-obsidian-summit` — Debian 13 server, Intel Core i5-13500, `systemd`, LVM `dm-0` over NVMe (`CT500P5PSSD8`), root-owned MongoDB on `tcp/27017`, GLIBC 2.41
- `stone-topaz-butte` — Dell Wyse 5070 thin client, Intel Pentium Silver J5005, LVM `dm-0` over 64 GB SATA flash, headless low-power Stone (Debian 13)

**Execution Principle:** `#![forbid(unsafe_code)]` pure Rust parsing over `/proc` and `/sys` with zero-subprocess cold paths, gated external probes only when hardware vendor IDs require them, and static `x86_64-unknown-linux-musl` fleet distribution.

---

## Capability Handle Map

Declared cold (zero hardware probing) in `crates/s2-adapter-linux/src/identity.rs`:

| Capability Handle | Advertising Status | Subsystem / Scope |
| :--- | :--- | :--- |
| `procfs` | Advertised (`identity.rs`) | `/proc/meminfo`, `/proc/mounts`, `/proc/stat`, `/proc/<pid>/*` zero-`unsafe` collectors (`host.rs`, `memory.rs`, `storage.rs`, `processes.rs`) |
| `sysfs_pci_usb` | Advertised (`identity.rs`) | `/sys/bus/pci`, `/sys/bus/usb`, `/sys/block`, PCIe/USB link bottleneck synthesis (`devices.rs`) |
| `drm_vram` | Advertised (`identity.rs`) | `/sys/class/drm/card*/device/mem_info_vram_*` (AMD `amdgpu`) and `lmem_*` (Intel `i915`/`xe`) VRAM/GTT telemetry (`memory.rs`) |
| `systemd` / `openrc` / `runit` | Advertised (`identity.rs`, passive path-detected) | Tri-init symmetry (`systemd`, `OpenRC`, `runit`) for services, dependency graphs, dry-run plans, and post-condition convergence (`services.rs`) |
| `proc_net_sockets` | Advertised (`identity.rs`) | `/proc/net/{tcp,tcp6,udp,udp6}` little-endian hex decoding, IPv4-mapped IPv6 normalization, inode-to-PID correlation (`sockets.rs`) |
| `procfs_storage_dedup` | Ledger handle (refined facet of `procfs`) | Canonical block-source mount deduplication for Btrfs subvolumes & bind mounts (`storage.rs`) |
| `sysfs_dm_slaves` | Ledger handle (refined facet of `sysfs_pci_usb`) | Recursive `/sys/block/dm-*/slaves/` and `md*/slaves/` physical bus & model resolution (`storage.rs`, `devices.rs`) |
| `nvidia_vram` | Ledger handle (companion to `drm_vram`) | PCI `0x10de`-gated `nvidia-smi` VRAM probe + companion `.1` GPU HDMI audio suppression (`memory.rs`, `devices.rs`) |
| `linux_display_subadapters` | Tier-0 GUI sub-adapters (`desktop/`) | Independent `LinuxDesktopAdapter` modules (`desktop/{gnome,kde,cosmic,hyprland,wlroots,x11,headless}.rs`) owning monitors, capture, and appearance (`desktop/mod.rs`) |
| `linux_dbus_portal` | Ledger handle (facet of `system.display.capture`) | Pure-Rust `#![forbid(unsafe_code)]`, zero-dep D-Bus wire protocol v1 client over `UnixStream` (`EXTERNAL` SASL auth, `Hello`, `AddMatch`, unicast `Request.Response`) (`desktop/dbus_portal.rs`) |
| `linux_media_pipeline` | Media encoders (`as mp4`/`aac`/`mp3`/`wav`) | Pure-Rust `Fmp4Muxer` + `WavEncoder` paired with low-latency `ffmpeg` H.264/AAC/MP3/decode ladder & pure-Rust PPM P6 decoder (`media.rs`) |
| `linux_push_events` | Tier-0 stream (`system.events`) | `#![forbid(unsafe_code)]` `pactl subscribe` audio topology push bridge into unified `SystemEventRecord` bus (`events.rs`) |

---

## Recorded Lessons

### 1. Btrfs Multi-Subvolume Mounts Inflating Storage 7x

- **OS Quirk / Trap:** Modern Linux distributions using Btrfs (such as CachyOS, Arch, and Fedora) mount multiple subvolumes (`/@`, `/@home`, `/@root`, `/@srv`, `/@cache`, `/@log`, `/@tmp`) as separate rows in `/proc/mounts` all backed by the same partition (`/dev/sda2`). Both `df -Pk` and `statvfs` report the entire backing partition capacity on every single subvolume mount point.
- **Observed Live Symptom:** On `test-01` (7 Btrfs subvolumes on a single `484 GB` `/dev/sda2` SSD), summing parsed `/proc/mounts` rows inflated total host storage **7x from `484 GB` → `3.24 TB`** and cluttered `s2 storage` with seven identical capacity rows.
- **Adapter Decision:** Canonicalize `/dev/*` mount source paths (`canonical_mount_source`) and group mounts by canonical backing device (`deduplicate_mounts`). Retain `"/"` when present (otherwise the shortest mount path for non-root bind mounts), compute total capacity once per backing device, and preserve multi-subvolume visibility via `format_volume_label` annotating `(btrfs: 7 subvols)` (or `(<fs>: <N> mounts)` for bind-mounted ext4/xfs volumes).
- **Capability Handle:** `procfs_storage_dedup` *(refined facet of `procfs`)*
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/storage.rs`: `canonical_mount_source`, `deduplicate_mounts`, `format_volume_label`, `read_storage_volumes`
  - Unit test: `deduplicates_btrfs_subvolumes_sharing_same_block_device`

---

### 2. LVM / `dm-0` Root Filesystems Masking Physical NVMe & SATA Drives as `virtual_bus`

- **OS Quirk / Trap:** Standard Debian/Ubuntu/RHEL LVM and LUKS root layouts mount `/` from `/dev/mapper/<vg>-<lv>`, which resolves to `/dev/dm-0`. In sysfs, `/sys/block/dm-0` resolves under `/sys/devices/virtual/block/dm-0`, hiding the underlying physical NVMe or SATA disk and its `device/model` string.
- **Observed Live Symptom:** On `stone-obsidian-summit` (NVMe `CT500P5PSSD8`) and `stone-topaz-butte` (64 GB SATA flash), direct sysfs inspection misclassified the root volume as `bus: virtual_bus` (or `raid`) with label `dm-0` instead of exposing its real `nvme`/`sata` hardware bus and physical drive model, and broke `disk -> storage/root` cross-domain exports.
- **Adapter Decision:** When a base block device starts with `dm-` or `md`, recursively traverse `/sys/block/<dev>/slaves/` up to depth 4 (`resolve_slave_block_device`) with a depth-bounded cycle guard, stripping partition suffixes (`nvme0n1p3` → `nvme0n1`, `sda3` → `sda`) to reach the real physical disk across both single-hop LVM and multi-hop LUKS+LVM stacks. Apply the same slave resolution in `devices.rs` so physical disks export `storage/root` cleanly.
- **Capability Handle:** `sysfs_dm_slaves` *(refined facet of `sysfs_pci_usb`)*
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/storage.rs`: `resolve_slave_block_device`, `resolve_block_info`
  - `crates/s2-adapter-linux/src/devices.rs`: `scan_sysfs_devices_with_nvidia` (block export indexing)
  - Unit test: `resolves_lvm_dm_slaves_to_physical_nvme_and_sata_devices`

---

### 3. Proprietary NVIDIA Drivers Omit DRM VRAM Sysfs & Expose Duplicate `.1` GPU HDMI Audio Functions

- **OS Quirk / Trap:** Two Linux discrete GPU traps compound on NVIDIA systems:
  1. Unlike AMD `amdgpu` (`/sys/class/drm/card*/device/mem_info_vram_total`) and Intel `i915`/`xe` (`lmem_total_bytes`), the proprietary NVIDIA Linux kernel driver (`0x10de`) does **not** publish VRAM capacity or usage in DRM sysfs.
  2. Multi-function PCIe GPUs expose a companion HDMI/DP audio controller on function `.1` (`0000:01:00.1`) sharing the exact same physical PCIe slot and link width/speed as the GPU function `.0` (`0000:01:00.0`).
- **Observed Live Symptom:** On `test-01` (NVIDIA GeForce RTX 3050 8 GiB seated in an x8-wired x16 slot):
  - Dedicated VRAM was completely invisible (`vram_total_mb: 0`), blinding placement queries and `s2 this`.
  - Function `0000:01:00.1` showed up as a duplicate bottlenecked audio controller repeating `gpu-0`'s PCIe x8-vs-x16 lane warning.
  - Meanwhile, unconditionally invoking `nvidia-smi` would incur wasted subprocess overhead on non-NVIDIA headless Stones (`stone-obsidian-summit`, `stone-topaz-butte`).
- **Adapter Decision:**
  1. Gate `nvidia-smi --query-gpu=name,memory.total,memory.used,memory.free,pci.bus_id --format=csv,noheader,nounits` behind a zero-subprocess cold sysfs check (`has_nvidia_pci_device` scanning `/sys/bus/pci/devices/*/vendor` for `0x10de`)—guaranteeing **zero subprocess cost on non-NVIDIA Stones**.
  2. Normalize `nvidia-smi`'s 8-hex-digit PCI domain (`00000000:01:00.0` → `0000:01:00.0`) to correlate 1:1 with sysfs `drm/card*`, and enforce `used_mb + available_mb == total_mb` despite NVIDIA driver reservation skew.
  3. Pre-index GPU PCI slot prefixes (`0000:01:00`) and suppress companion `.1` audio functions while preserving standalone motherboard audio (`0000:00:1f.3`). Pair with `parse_pcie_link_for_class(..., is_gpu)` so true lane-width bottlenecks (`x8 < x16`) still fire while idle GPU Gen-only ASPM downclocking does not.
- **Capability Handle:** `nvidia_vram` *(companion to `drm_vram` & `sysfs_pci_usb`)*
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/memory.rs`: `has_nvidia_pci_device`, `query_nvidia_smi_gpus`, `parse_nvidia_smi_csv`, `normalize_pci_bus_id`, `memory_pools_from_nvidia`
  - `crates/s2-adapter-linux/src/devices.rs`: `scan_sysfs_devices_with_nvidia`, `pci_slot_prefix`, `parse_pcie_link_for_class`
  - Unit tests: `parses_nvidia_smi_csv_and_synthesizes_consistent_vram_pool`, `gates_nvidia_smi_on_pci_vendor_10de`, `enriches_nvidia_gpu_flags_width_bottleneck_and_skips_companion_hdmi_audio`

---

### 4. Unprivileged `/proc/<root-pid>/fd/*` Blocks Mapping Root Listening Sockets to Owning PIDs

- **OS Quirk / Trap:** Linux exposes every host TCP/UDP socket and its kernel inode world-readably in `/proc/net/{tcp,tcp6,udp,udp6}`, but mapping that inode back to an owning process requires reading `/proc/<pid>/fd/*` symlinks (`socket:[<inode>]`). The kernel rejects `read_dir` / `read_link` with `EACCES` for any process owned by another UID (such as `root` or `mongodb`).
- **Observed Live Symptom:** Running `s2 sockets` as an unprivileged user on `stone-obsidian-summit` accurately detected MongoDB listening on wildcard `0.0.0.0:27017` (triggering `SENSITIVE_PORT_EXPOSURE` in `s2 doctor`), but could not inspect `/proc/<mongod-pid>/fd/*`. Representing unresolved ownership as `pid: 0` misleads operators and LLMs into confusing an inaccessible root daemon with kernel `PID 0`.
- **Adapter Decision:** Never drop unmapped sockets (security exposure auditing must stay accurate under standard user tokens) and never fabricate ownership. Under the v0.3 Adapter Contract, unresolvable socket ownership due to caller privilege boundaries is represented honestly as `pid: null` (`process_name: "unprivileged"`) rather than fake `pid: 0` *(tracked for `SocketBinding.pid: Option<u64>` schema promotion; v0.1 `bind_sockets_with_inodes` currently falls back to sentinel `0` / `"unknown"` while `services.rs` skips `pid == 0` during socket-to-service joins)*.
- **Capability Handle:** `proc_net_sockets`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/sockets.rs`: `parse_proc_net_table`, `scan_proc_socket_inodes`, `bind_sockets_with_inodes`, `decode_proc_ipv4_hex`, `decode_proc_ipv6_hex`
  - Unit tests: `decodes_proc_net_tcp_hex_and_synthesizes_exposure`, `decodes_ipv6_and_ipv4_mapped_addresses_and_inode_links`

---

### 5. Dual Init-System Symmetry (`systemd` vs. `OpenRC`) & Static `x86_64-musl` Eliminating GLIBC Drift

- **OS Quirk / Trap:** Real Linux fleets break two naive assumptions simultaneously:
  1. **Init fragmentation:** Workstations and Debian/Arch servers run `systemd` (`systemctl list-units` / `systemctl show`), while lightweight Alpine edge Stones run `OpenRC` (`rc-status -a`, `rc-service`, `rc-update`, `/etc/runlevels/*`, and `/etc/init.d/<svc>` `depend() { need ...; use ...; }` scripts).
  2. **GLIBC forward-incompatibility:** Dynamically linked `x86_64-unknown-linux-gnu` binaries built on rolling-release hosts (CachyOS `GLIBC 2.44`) refuse to launch on Debian 13 (`GLIBC 2.41`) or Alpine (`musl`) with dynamic linker symbol errors.
- **Observed Live Symptom:** Copying a dynamically linked Linux binary from `test-01` (GLIBC 2.44) to `stone-obsidian-summit` or `stone-topaz-butte` (Debian 13, GLIBC 2.41) failed immediately at startup (`version 'GLIBC_2.44' not found`), and any `systemd`-only assumption broke Alpine OpenRC targets.
- **Adapter Decision:**
  1. Detect the host supervisor passively with zero subprocesses via `InitSystem::detect()` (`/run/systemd/system` → `systemd`, `/run/openrc` or `/sbin/rc-service` → `openrc`), advertising the active capability handle cold in `AdapterInfo.capabilities` and dispatching into symmetric pure parsers + transactional dry-run/convergence plans (`build_service_verb_plan`).
  2. Build and ship Linux fleet binaries statically linked against **`x86_64-unknown-linux-musl`**, guaranteeing a single portable binary that executes identically across CachyOS (`GLIBC 2.44`), Debian 13 (`GLIBC 2.41`), and Alpine (`musl`) with zero runtime shared-library drift.
- **Capability Handle:** `systemd` / `openrc`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/identity.rs`: `InitSystem::detect`, `InitSystem::detect_from_paths`, `build_adapter_info`
  - `crates/s2-adapter-linux/src/services.rs`: `parse_systemd_list_units`, `parse_systemd_show`, `systemd_props_to_records`, `parse_openrc_status`, `parse_openrc_init_script_deps`, `openrc_rows_to_records`, `build_service_verb_plan`, `execute_service_verb`
  - Unit tests: `builds_adapter_info_for_systemd_and_openrc`, `parses_systemd_list_units_including_failed_bullet`, `parses_systemd_show_builds_dependencies_and_dry_run_plan`, `parses_openrc_status_deps_and_dry_run_plan`

---

### 6. Linux Desktop Compositor Fragmentation (KDE Plasma 6, GNOME Wayland, wlroots/Hyprland, X11, Headless)

- **OS Quirk / Trap:** Linux has no single universal display server or monitor/capture API. Every desktop stack exposes a distinct protocol: Hyprland (`hyprctl monitors -j` + `grim`), KDE Plasma 6 (`kscreen-doctor -j` + `spectacle -b -n -f -o`), wlroots/Sway (`wlr-randr` + `grim`), GNOME Wayland (`org.gnome.Mutter.DisplayConfig` + `xdg-desktop-portal`), X11 (`xrandr` + `ffmpeg -f x11grab`), and headless thin clients (zero graphical session).
- **Observed Live Symptom:** Before adding compositor sub-adapters, `bluefin` (Bluefin 44 GNOME Wayland with a live `Gateway 2000 22" 1920x1080@60` on `HDMI-1`) and `test-01` (CachyOS KDE Plasma 6) reported zero monitors and failed `screen.capture`, whereas `stone-topaz-butte` (headless Debian 13) needed to honestly omit display capabilities rather than failing noisily.
- **Adapter Decision:** Implement a composable Linux display sub-adapter ladder that probes the active graphical stack (`hyprctl` → `kscreen-doctor -j` → `wlr-randr` → `org.gnome.Mutter.DisplayConfig` GVariant parser → `xrandr`) and pairs each compositor with its native capture path (`grim`, `spectacle` with `.ppm` direct fast-path + `.png` fallback, pure-Rust D-Bus `xdg-desktop-portal`, `ffmpeg -f x11grab`). On headless machines (`stone-topaz-butte`), `s2 capabilities` honestly omits `system.display.*` and `system.audio.*` (11/11 headless capabilities) and returns sibling-hinted `capability_unavailable` errors.
- **Capability Handle:** `linux_display_subadapters`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/desktop/{mod,hyprland,kde,wlroots,gnome,x11,headless}.rs`: `LinuxDesktopAdapter`, `resolve_desktop`, `all_desktop_adapters`, `parse_hyprctl_monitors_json`, `parse_kscreen_doctor_json`, `parse_wlr_randr_output`, `parse_mutter_display_config`, `parse_xrandr_output`, `capture_wayland_spectacle`
  - Unit tests: `resolve_desktop_dispatches_each_stack_and_all_desktop_adapters_is_deterministic`, `parse_kscreen_doctor_json_handles_multi_monitor_empty_and_inactive_outputs`, `parse_mutter_display_config_parses_bluefin_single_and_multi_monitor`, `headless_degradation_omits_display_capabilities_and_returns_clean_errors`

---

### 7. GNOME 41+ `Shell.Screenshot` Lockdown & `xdg-desktop-portal` Unicast `Request.Response`

- **OS Quirk / Trap:** GNOME 41+ restricts `org.gnome.Shell.Screenshot` with `AccessDenied`, pushing capture onto `org.freedesktop.portal.Screenshot.Screenshot`. Critically, `xdg-desktop-portal` delivers the completion signal (`org.freedesktop.portal.Request.Response`) **unicast** exclusively to the caller's unique D-Bus connection name (e.g. `:1.175`). Spawning two separate CLI processes (`gdbus monitor` + `gdbus call`) opens two independent D-Bus connections, so `gdbus monitor` never receives `gdbus call`'s unicast reply (and modern `dbus-broker` ignores non-matching eavesdropping). Additionally, portal screenshot writes a temporary PNG under `~/Pictures/`, and cancelling a multi-frame stream mid-flight can leave an in-flight 0-byte placeholder file.
- **Observed Live Symptom:** On `bluefin` (Bluefin 44 / `dbus-broker`), `org.gnome.Shell.Screenshot` returned `AccessDenied`, and a two-process `gdbus monitor` + `gdbus call` harness timed out after 4 s even though GNOME had already captured a `2.8 MiB` PNG (`~/Pictures/Screenshot-3.png`). Switching to a single persistent Unix-socket connection delivered the `Response` signal in `~819 ms`.
- **Adapter Decision:** Built a self-contained, `#![forbid(unsafe_code)]`, zero-dependency **D-Bus wire protocol v1 client** (`mod dbus_portal` over `std::os::unix::net::UnixStream`) using `EXTERNAL` SASL auth (`\0AUTH EXTERNAL <hex(ascii_uid)>\r\n`) on a single connection: `Hello` → `AddMatch` (covering both `dbus-broker` and classic `dbus-daemon`) → `org.freedesktop.portal.Screenshot.Screenshot` (`{'interactive': <false>}`) → wait for matching unicast `Request.Response`, followed by RAII `RemoveFileOnDrop` cleanup of the temporary PNG. Verified live on `bluefin`: `screen.preview` (`320×180` PNG), `screen.capture width=640` (`640×360` PNG), MJPEG stream, and live `screen.capture + audio/playback as mp4` (`ffprobe`-verified `640×360 H.264 + 48 kHz stereo AAC`). *(Next performance tier for 30–60 Hz GNOME continuous streaming with zero disk writes: `org.freedesktop.portal.ScreenCast` + PipeWire video stream.)*
- **Capability Handle:** `linux_dbus_portal`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/desktop/dbus_portal.rs`: `parse_dbus_unix_socket_path`, `encode_dbus_external_auth`, `build_portal_screenshot_call`, `parse_dbus_message`, `parse_portal_response_body`, `capture_via_xdg_portal` (`desktop/mod.rs`: `RemoveFileOnDrop`)
  - Unit tests: `parse_dbus_unix_socket_path_handles_standard_guid_percent_encoded_lists_and_ignores_others`, `encode_dbus_external_auth_encodes_ascii_decimal_uid_as_hex`, `build_portal_screenshot_call_frames_and_aligns_wire_protocol_v1_cleanly`, `parse_dbus_message_header_and_body_handles_le_be_bluefin_response_and_errors`

---

### 8. SSH & Background Daemon Sessions Missing `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR`, and `DBUS_SESSION_BUS_ADDRESS`

- **OS Quirk / Trap:** Non-interactive SSH shells and background `s2 serve` daemons do not inherit desktop environment variables (`WAYLAND_DISPLAY`, `DISPLAY`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`), causing `gsettings`, `kscreen-doctor`, `wl-paste`, and session D-Bus connections to fail or silently misclassify an active desktop host as headless TTY.
- **Observed Live Symptom:** Over SSH on `bluefin` and `test-01`, `s2 appearance` initially fell back to `linux/tty-ansi` instead of `linux/gnome-gsettings`, and `s2 display.monitors` returned 0 rows until the Wayland/D-Bus env vars were exported manually.
- **Adapter Decision:** Passively discover the active user's runtime sockets (`/run/user/<uid>/wayland-*`, `/tmp/.X11-unix/X*`, `/run/user/<uid>/bus`) in `discover_linux_display_env` / `display_child_env` and propagate them automatically to every graphical sub-command (`gsettings`, `gdbus`, `kscreen-doctor`, `spectacle`, `wl-paste`) and the pure-Rust D-Bus client. Verified live on `bluefin`: `s2 display.monitors` and `s2 appearance` (`linux/gnome-gsettings`) succeed over bare SSH with zero manual exports.
- **Capability Handle:** `linux_display_subadapters`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/desktop/mod.rs`: `detect_display_env`, `display_child_env`, `run_display_cmd`
  - `crates/s2-adapter-linux/src/namespaces.rs`: `run_cmd_with_env` (`gsettings` & `wl-paste` session propagation)
  - Unit test: `display_session_socket_and_crop_helpers_are_deterministic`

---

### 9. `ffmpeg` `rawvideo` Pipe Demuxer Buffering Empty SPS/PPS on Low-FPS VFR Streams

- **OS Quirk / Trap:** When feeding low-FPS live frames (e.g. `every .5s` or static-image `watch 'cover.ppm' + audio as mp4` at `1–2 Hz`) into `ffmpeg -f rawvideo -r 1 -c:v libx264`, `ffmpeg`'s rawvideo demuxer and `libx264` lookahead buffer ~5 frames before emitting the initial Annex-B SPS/PPS NAL units needed to construct the ISO BMFF `avcC` init segment.
- **Observed Live Symptom:** On `test-01` (CachyOS) and `bluefin`, low-rate MP4 pipelines produced zero `avcC` bytes or stalled waiting for SPS/PPS on short captures.
- **Adapter Decision:** Pass `-fflags +nobuffer -flags low_delay -flush_packets 1`, clamp the internal pipe demuxer rate to `gop.max(15)` (while preserving true variable frame durations inside S²'s pure-Rust `Fmp4Muxer`), and bootstrap up to 3 warm-up frames in `FfmpegH264Encoder::open()` so SPS/PPS + `avcC` are populated deterministically before frame 0. Verified live via `ffprobe` on both `test-01` and `bluefin` (`h264` + `aac` 48 kHz stereo).
- **Capability Handle:** `linux_media_pipeline`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/media.rs`: `FfmpegH264Encoder`, `build_ffmpeg_h264_args`, `extract_h264_chunk`, `strip_adts_frames`
  - Unit tests: `command_builders_h264_aac_mp3_args`, `extract_h264_chunk_populates_sps_pps_and_builds_avcc`, `strip_adts_frames_multi_frame_back_to_back`

---

### 10. Immutable Atomic Distros (`composefs` / `ostree` on Bluefin) & Cross-Distro `musl` Fleet Parity

- **OS Quirk / Trap:** Immutable Fedora Atomic / Bluefin workstations mount `/` as a read-only `composefs` overlay backed by `ostree` with `/var/home` bind mounts, alongside `chronyc`, `wl-clipboard`, and PipeWire, while rolling CachyOS (`GLIBC 2.44`), Debian 13 (`GLIBC 2.41`), and Alpine (`musl`) diverge sharply in shared libraries and userland tools.
- **Observed Live Symptom:** Live fleet verification confirmed a single stripped `14 MiB` `x86_64-unknown-linux-musl` binary built once on `test-01` runs identically across all three Linux classes with zero dependency issues:
  - `bluefin` (Bluefin 44 Immutable, GNOME Wayland): **29/29** capabilities, live `Gateway 2000 22"` monitor, GNOME `gsettings`, pure-Rust D-Bus Wayland capture, PipeWire spectrum/WAV/AAC/MP3/MJPEG/A+V fMP4, and remote LAN `HTTP 403 policy_denied` enforcement on `local`-only `display.capture`.
  - `test-01` (CachyOS, KDE Plasma 6, RTX 3050): **26/26** capabilities, NVIDIA VRAM, PipeWire spectrum/WAV/AAC/MP3, `cover.ppm + audio as mp4`, Koi HTTPS (`https://s2.test-01.internal`).
  - `stone-topaz-butte` (Debian 13 headless thin client): **11/11** honest headless capabilities (`linux/tty-ansi`, `linux/timedatectl`), clean sibling-hinted refusal on `audio`/`screen.capture`, protobuf/CBOR, `watch events`, `watch metrics`.
- **Adapter Decision:** Standardize Linux fleet distribution on static `x86_64-unknown-linux-musl` builds + runtime capability probing (zero compile-time distro forks) and enforce strictest-ring `min(ring(source_i))` trust policy across composed multi-track pipelines so `local`-only capabilities (`display.capture`, `audio.devices.recording`, `system.file.read`) are never leaked over LAN `s2 serve`.
- **Capability Handle:** `procfs_storage_dedup`, `linux_display_subadapters`, `linux_dbus_portal`, `linux_media_pipeline`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/namespaces.rs`: `LinuxNamespaceProbe`, `capabilities_for_probe`
  - `crates/s2-engine/src/policy.rs` & `crates/s2-engine/src/pipeline.rs`: `CapabilityPolicy`, strictest-ring pipeline composition
  - Unit tests: `honest_capability_lattice_headless_vs_desktop`, `headless_s2_engine_returns_sibling_hint_and_reads_clock_and_tty_appearance`

---

### 11. `gsettings` Shadowing KDE Plasma 6 Over Bare SSH & Plasma 6 `ColorSchemeHash`

- **OS Quirk / Trap:** On KDE Plasma 6 distros (such as CachyOS / Arch), GTK dependencies install `gsettings` alongside `kreadconfig6`. Over bare SSH or inside a background `s2 serve` daemon where `XDG_CURRENT_DESKTOP` is unset, preferring `gsettings` over KDE tools hijacks `system.appearance` and returns stale GNOME defaults (`adwaita-d.jxl`, `#023c88`). Additionally, Plasma 6 frequently writes `ColorSchemeHash=` under `[General]` in `~/.config/kdeglobals` without a plain `ColorScheme=` key.
- **Observed Live Symptom:** On `test-01` (CachyOS KDE Plasma 6), bare-SSH `s2 appearance` reported `backend=linux/gnome-gsettings` with GNOME Adwaita defaults instead of KDE's actual CachyOS wallpaper (`/usr/share/wallpapers/cachyos-wallpapers/north.png`) and dark Breeze/CachyOS window colors (`32,35,38` / `252,252,252`).
- **Adapter Decision:** When `XDG_CURRENT_DESKTOP` is unset, passively scan `/proc/<pid>/comm` (`detect_running_desktop_from_proc` / `infer_desktop_from_process_names`) for live compositor processes (`plasmashell`/`kwin_wayland` → `KDE`, `gnome-shell` → `GNOME`, `Hyprland` → `Hyprland`, `sway` → `sway`) with zero subprocesses. For `KdePlasma`, when `ColorScheme` is empty, derive `dark`/`light` from `[Colors:Window] BackgroundNormal` BT.709 luminance (`infer_theme_from_rgb_hex`). Verified live on `test-01`: bare-SSH `s2 appearance` reports `backend=linux/kde-plasma`, `background.image=/usr/share/wallpapers/cachyos-wallpapers/north.png`, `background.color=#202326`, `foreground.color=#fcfcfc`, `theme=dark`.
- **Capability Handle:** `linux_display_subadapters` *(KDE Plasma 6 appearance facet)*
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/namespaces.rs`: `infer_desktop_from_process_names`, `detect_running_desktop_from_proc`
  - `crates/s2-adapter-linux/src/desktop/kde.rs`: `KdePlasmaDesktop`, `infer_theme_from_rgb_hex`
  - Unit test: `passive_proc_desktop_inference_prevents_gsettings_shadowing_kde_plasma`

---

### 12. OpenRC `supervise-daemon` Brackets Embed Uptime & Respawn Count (`[ started 00:04:27 (0) ]`)

- **OS Quirk / Trap:** Standard OpenRC init scripts print `[  started  ]` in `rc-status -a`, but services managed by OpenRC's `supervise-daemon` append uptime and respawn count inside the status brackets (for example, `[  started 00:04:27 (0) ]`). Exact string matching on the bracket contents misclassifies active supervised daemons as `down`.
- **Observed Live Symptom:** On `test-03` (Alpine Linux v3.24), both `koi` (`[  started 00:04:27 (0) ]`) and `sddm` (`[  started 00:04:27 (0) ]`) were reported as `status: down` in `s2 services` despite running cleanly.
- **Adapter Decision:** Extract the leading whitespace-delimited state token inside `[ ... ]` (`started`, `starting`, `stopping`, `crashed`/`failed`, `stopped`/`inactive`) in `parse_openrc_status`. Verified live on `test-03`: `koi`, `sddm`, `sshd`, and `ntpd` all report `up` accurately.
- **Capability Handle:** `openrc`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/services.rs`: `parse_openrc_status`
  - Unit test: `parses_alpine_324_openrc_supervise_daemon_status_rows`

---

### 13. Non-`systemd` (`dbus-run-session`) Session Bus Lives at `/tmp/dbus-*` & `/proc/<pid>/environ`

- **OS Quirk / Trap:** On `systemd` distributions, `systemd --user` binds the session bus deterministically at `/run/user/<uid>/bus`. On non-`systemd` distros (Alpine OpenRC, Void `runit`, Gentoo OpenRC, Artix, Devuan), display managers launch `dbus-run-session`, creating a randomized socket like `/tmp/dbus-lV0kl07vpH` and exporting `DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/dbus-...,guid=...` only inside the desktop session's process tree.
- **Observed Live Symptom:** Over bare SSH on `test-03` (Alpine 3.24 + KDE Plasma 6), `s2 get screen.preview` failed because neither `/run/user/1000/bus` nor `DBUS_SESSION_BUS_ADDRESS` existed, preventing `spectacle` and `desktop/dbus_portal.rs` from connecting to KWin / `xdg-desktop-portal-kde`.
- **Adapter Decision:** When `DBUS_SESSION_BUS_ADDRESS` is unset and `/run/user/<uid>/bus` is absent, scan same-UID live desktop processes (`plasmashell`, `kwin_wayland`, `gnome-shell`, `Hyprland`, `sway`, `dbus-run-session`) via `/proc/<pid>/environ` (`parse_proc_environ_desktop_vars` / `discover_desktop_proc_environ`), falling back to live current-UID `/tmp/dbus-*` Unix sockets (`find_tmp_dbus_socket`), and propagate the discovered `DBUS_SESSION_BUS_ADDRESS` into `display_child_env()` and `dbus_portal::resolve_dbus_session_socket_path()`. Verified live on `test-03` over bare SSH with zero manual env vars.
- **Capability Handle:** `linux_display_subadapters`, `linux_dbus_portal`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/desktop/mod.rs`: `DesktopProcEnv`, `parse_proc_environ_desktop_vars`, `discover_desktop_proc_environ`, `find_tmp_dbus_socket`, `display_child_env`
  - `crates/s2-adapter-linux/src/desktop/dbus_portal.rs`: `resolve_dbus_session_socket_path`
  - Unit test: `parse_proc_environ_desktop_vars_extracts_alpine_plasma6_dbus_run_session`

---

### 14. Zero-`ffmpeg` Pure-Rust RFC-1951 PNG Decoding & Alpine BusyBox `ntpd` Clock Telemetry

- **OS Quirk / Trap:** Minimal Linux installations (like Alpine Linux v3.24) ship without `ffmpeg`, ImageMagick (`convert`), `timedatectl`, or `chronyc`. KDE `spectacle` writes dynamic-Huffman PNGs even when passed a `.ppm` filename, and Alpine runs BusyBox `ntpd` via OpenRC (`/run/openrc/started/ntpd`, `/etc/conf.d/ntpd` `NTPD_OPTS="-N -p pool.ntp.org"`).
- **Observed Live Symptom:** On `test-03` (Alpine 3.24, zero `ffmpeg`/`convert`), `spectacle` captured the live `1920×1080` screen successfully into a PNG temp file, then `decode_image_file_with_probe` failed demanding `ffmpeg`/`convert`; meanwhile `s2 clock` reported `ntp.synced: false` and empty `ntp.server` even though OpenRC `ntpd` was running against `pool.ntp.org`.
- **Adapter Decision:**
  1. Implemented a `#![forbid(unsafe_code)]`, zero-dependency, full RFC-1950/1951 PNG decoder (`s2_engine::decode_png_rgb24` supporting stored, fixed, and dynamic Huffman `BTYPE=2`, all 5 PNG scanline filters, and 8-bit Gray/RGB/Palette/GrayAlpha/RGBA with strict zip-bomb caps) and wired it as an in-process fast-path in `s2_adapter_linux::media::decode_image_file_with_probe` (also eliminating per-frame `ffmpeg` spawns on Bluefin GNOME portal PNGs).
  2. Added `/run/openrc/started/ntpd` + `/etc/conf.d/ntpd` / `/etc/ntp.conf` parsers under `ClockBackend::PosixClock`. Verified live on `test-03`: bare-SSH `s2 get screen.preview` (`62.0 KiB` PNG), live 2-frame `mjpeg` (`124.3 KiB`), and `s2 clock` (`ntp.synced: true`, `ntp.server: pool.ntp.org`) all succeed with zero `ffmpeg` installed.
- **Capability Handle:** `linux_media_pipeline`, `linux_display_subadapters`
- **Code & Test Anchor:**
  - `crates/s2-engine/src/display.rs`: `decode_png_rgb24`
  - `crates/s2-adapter-linux/src/media.rs`: `try_decode_png_in_process`, `decode_image_file_with_probe`
  - `crates/s2-adapter-linux/src/namespaces.rs`: `parse_alpine_confd_ntpd_server`, `parse_ntp_conf_server`, `read_host_ntp_status`
  - Unit tests: `decode_png_rgb24_decodes_real_libz_dynamic_huffman_rgba_png`, `decode_png_works_in_process_without_ffmpeg_or_convert`, `alpine_busybox_openrc_ntpd_parsers_and_posix_clock_status`

---

### 15. Linux `h264_nvenc` Surface Delay & Dual-GPU VAAPI Render Node Selection

- **OS Quirk / Trap:** Two Linux GPU encoding traps compound on NVIDIA + Intel/AMD dual-GPU desktops:
  1. Even with `-preset p1 -tune ull`, FFmpeg's `h264_nvenc` holds 4 internal surfaces before emitting frame 0 unless `-zerolatency 1 -delay 0` is passed (which drops first-frame emission to frame #2).
  2. On dual-GPU systems where an NVIDIA discrete card occupies `/dev/dri/renderD128` (`vendor=0x10de`, no VAAPI H.264 encoder) and the Intel/AMD iGPU occupies `/dev/dri/renderD129` (`vendor=0x8086`/`0x1002`), hardcoding `-vaapi_device /dev/dri/renderD128` fails VAAPI with `No usable encoding entrypoint found`.
- **Observed Live Symptom:** On `test-cachyos` (CachyOS, RTX 3050 on `renderD128` + Intel HD 630 on `renderD129`), `s2 watch clip.mkv hw=on bitrate=4M as mp4` timed out on `h264_nvenc`'s 3-frame bootstrap and failed `h264_vaapi` against `renderD128`.
- **Adapter Decision:** Pass `-zerolatency 1 -delay 0` to `h264_nvenc`, expand bootstrap priming to up to 5 frames (exiting immediately once SPS/PPS arrive), and scan `/sys/class/drm/renderD*/device/vendor` (`select_vaapi_render_device_from_entries`) to pick a non-NVIDIA render node for VAAPI on dual-GPU hosts.
- **Capability Handle:** `linux_media_pipeline` *(hardware GPU H.264 ladder)*
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/media.rs`: `build_ffmpeg_h264_args_for_backend`, `select_vaapi_render_device_from_entries`, `FfmpegH264Encoder::open_backend`

---

### 16. NixOS Non-FHS Layout (`/nix/store` Bind Mount, `/etc/zoneinfo`, Zero `/lib64/ld-linux`, Default-Deny Firewall)

- **OS Quirk / Trap:** NixOS breaks four common FHS Linux assumptions simultaneously:
  1. There is no `/lib64/ld-linux-x86-64.so.2`, `/usr/bin`, or `/usr/share/zoneinfo` — dynamically linked glibc binaries fail with `No such file or directory` unless wrapped via `nix-ld`/`patchelf`, binaries live under `/run/current-system/sw/bin` and `/nix/store/<hash>-*`, and `/etc/localtime` symlinks to `/etc/zoneinfo/<IANA>`.
  2. `/nix/store` is mounted as a read-only bind mount over the root block device (`/dev/sda2`), appearing as a second full-capacity row in `/proc/mounts`.
  3. `firewall.service` is enabled by default with a strict drop policy blocking LAN TCP `7722` and UDP `5353` (mDNS) until explicitly opened in `/etc/nixos/configuration.nix` (`networking.firewall.allowedTCPPorts = [ 7722 ]; networking.firewall.allowedUDPPorts = [ 5353 ];`).
- **Observed Live Symptom:** On `test-nixos` (NixOS 26.11 Zokor, Wyse 5070 Pentium J5005, headless), S²'s static `x86_64-unknown-linux-musl` single binary executed immediately with **zero** `nix-ld`/`patchelf`/`nixpkgs` wrapper, passed `s2 doctor` with `OK (0 anomalies)` across 114 entities, deduplicated `/` + `/nix/store` into a single `root` volume (`64GB SATA Flash (ext4: 2 mounts)`), and resolved `system.clock` (`2.nixos.pool.ntp.org`, `America/New_York`) and `/nix/store/*` `binary_path`s cleanly—while LAN probes to `:7722` and mDNS were silently dropped by NixOS's default-deny `firewall.service`.
- **Adapter Decision:** Preserve zero hardcoded `/usr/bin/*` paths across `s2-adapter-linux`, keep static `x86_64-unknown-linux-musl` as the canonical Linux fleet artifact, keep `split_once("zoneinfo/")` generic for both `/usr/share/zoneinfo/` and `/etc/zoneinfo/`, and rely on canonical block-source mount deduplication (`deduplicate_mounts`) to absorb `/nix/store` cleanly. Document the required two-line `networking.firewall` declaration for NixOS fleet nodes.
- **Capability Handle:** `procfs`, `procfs_storage_dedup`, `systemd`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/storage.rs`: `deduplicate_mounts`
  - `crates/s2-adapter-linux/src/namespaces.rs`: `parse_localtime_symlink`
  - Unit test: `parse_localtime_symlink` NixOS `/etc/zoneinfo/America/New_York` assertion in `namespaces.rs`

---

### 17. Pop!_OS 24.04 COSMIC (`cosmic-comp`, `wayland-1-renderD128` Auxiliary Socket, Layered RON Config, & `cosmic-screenshot`)

- **OS Quirk / Trap:** System76's Rust Wayland desktop (`cosmic-comp`) introduces four distinct seams compared to GNOME, KDE, and generic `wlroots`:
  1. `cosmic-comp` creates an auxiliary DRM render-node socket `/run/user/<uid>/wayland-1-renderD128` alongside the real display socket `wayland-1`; naive prefix matching on `wayland-*` can bind the wrong socket.
  2. Display enumeration uses `cosmic-randr list` (not `wlr-randr`, `kscreen-doctor`, or GNOME Mutter D-Bus `DisplayConfig`).
  3. Because Pop!_OS still ships `gsettings` for GTK compatibility, bare SSH sessions (`XDG_CURRENT_DESKTOP` unset) fall back to stale GNOME `gsettings` (`theme: light`, legacy wallpaper) instead of COSMIC's real layered RON configuration (`~/.config/cosmic/<app>/v1/<key>` overriding `/usr/share/cosmic/<app>/v1/<key>`).
  4. Non-interactive screen capture succeeds silently and cleanly via `cosmic-screenshot --interactive=false --modal=false --notify=false --save-dir <tmp_dir>` (printing the saved PNG path to stdout), whereas an unprimed bare D-Bus portal call can time out.
- **Observed Live Symptom:** Before `desktop/cosmic.rs`, `test-popos` (Pop!_OS 24.04 COSMIC, zero `ffmpeg`) reported `0` rows on `s2 get system.display.monitors`, fell back to `linux/gnome-gsettings` (`light` theme instead of COSMIC `dark` + `#63d0df` cyan accent + Orion Nebula wallpaper), and timed out on `s2 get screen.preview`.
- **Adapter Decision:** Added a dedicated `#![forbid(unsafe_code)]` sub-adapter `crates/s2-adapter-linux/src/desktop/cosmic.rs` (`linux/cosmic-wayland`, `linux/cosmic-config`):
  1. Tightened `is_wayland_socket_name` in `desktop/mod.rs` to match `wayland-<digits>` strictly (skipping `wayland-1-renderD128`).
  2. Added passive `/proc/<pid>/comm` detection for `cosmic-comp` / `cosmic-session` ahead of `gsettings`.
  3. Parsed `cosmic-randr list` for monitors, `cosmic-screenshot --interactive=false ...` decoded in-process via `s2_engine::decode_png_rgb24` (zero `ffmpeg` required, with `dbus_portal` fallback), and pure-Rust layered RON readers/writers for `CosmicTheme.Mode/v1/is_dark`, `CosmicTheme.{Dark|Light}/v1/{background,accent}`, and `CosmicBackground/v1/all`.
  4. Verified live on `test-popos` over bare SSH: `HDMI-A-2 (Gateway 2000 KX2153, 1920x1080@60 Hz)`, `theme: dark`, `#1b1b1b` / `#63d0df`, `85 KiB` `320×180` `screen.preview` PNG, `170 KiB` 2-frame MJPEG stream, and LAN `HTTP 403 policy_denied` enforcement.
- **Capability Handle:** `linux_display_subadapters` (`linux/cosmic-wayland`, `linux/cosmic-config`)
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/desktop/cosmic.rs`: `CosmicDesktopAdapter`, `parse_cosmic_randr_list`, `parse_cosmic_ron_base_rgb`, `parse_cosmic_background_ron`, `update_cosmic_background_ron`
  - `crates/s2-adapter-linux/src/desktop/mod.rs`: `is_wayland_socket_name`, `COSMIC_DESKTOP`, `DESKTOP_PROCESS_PRIORITY`
  - `crates/s2-adapter-linux/src/namespaces.rs`: `AppearanceBackend::CosmicConfig`, `infer_desktop_from_process_names`
  - Unit tests: `parse_cosmic_randr_list_parses_real_pop_os_single_multi_and_disabled_outputs`, `wayland_socket_discovery_skips_cosmic_renderd_auxiliary_socket`, `passive_cosmic_detection_takes_priority_over_gsettings`, `cosmic_ron_theme_and_background_parsers_cover_dark_light_accent_and_wallpapers`

---

### 18. Void Linux `runit`: `0700 root:root` Supervise Directories, `runsv` Child Tracing, & `sv check` Dependencies

- **OS Quirk / Trap:** On Void Linux (`PID 1 = runit`), every enabled service is symlinked from `/var/service/<name> -> /etc/sv/<name>`, supervised by a `runsv <name>` process spawning both the service daemon and a companion logger (`vlogger`/`svlogd`). However, `/run/runit/supervise.<name>` is owned `0700 root:root`, causing `sv status /var/service/*` to fail with `unable to open supervise/ok: access denied` for every unprivileged caller.
- **Observed Live Symptom:** Before `InitSystem::Runit`, Void Linux (`test-void`) fell into `init: unknown` with `0/0` services, while unprivileged `sv status /var/service/*` emitted 13 `access denied` warnings.
- **Adapter Decision:** Added native `InitSystem::Runit` (`linux/procfs+sysfs+runit`, capability `runit`):
  1. Passively detect `runit` via `/run/runit`, `/var/service`, or `/etc/runit` when `systemd`/`OpenRC` markers are absent.
  2. Enumerate installed services from `/etc/sv/*` (dirs containing `run`) and enabled autostart services from `/var/service/*`.
  3. Parse `/etc/sv/<name>/run` for the final `exec` binary (skipping `exec 2>&1`) and `sv check <dep>` / `sv start <dep>` dependency edges (e.g. `NetworkManager` and `lightdm` depending on `dbus`).
  4. Resolve live PID, `working_set_mb`, and `up`/`down` state purely via `/proc` (`resolve_runit_from_proc`: match `runsv <svc>` supervisors to their direct non-logger child, skipping `vlogger`/`svlogd`/`multilog`), using `sv status` when running elevated and planning `sv start|stop|restart <id>`, `ln -s /etc/sv/<id> /var/service/<id>`, and `rm -f /var/service/<id>` with transitive blast radius.
  5. Verified live on `test-void` (`void`): `13/33` services up with exact PIDs/RAM, `s2 service dbus stop --dry-run` reporting `blast_radius: 2 [NetworkManager, lightdm]`, `s2 doctor` = `OK (5/5 domains complete)`, and `s2 setup --check` emitting `/etc/sv/s2/run` + `xbps-install`.
- **Capability Handle:** `runit`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/identity.rs`: `InitSystem::Runit`, `detect_from_paths`
  - `crates/s2-adapter-linux/src/services.rs`: `parse_runit_run_script`, `parse_runit_sv_status_output`, `resolve_runit_from_proc`, `runit_records_from_data`
  - `crates/s2-adapter-linux/src/setup.rs`: `build_daemon_item` (`"runit"`)
  - Unit tests: `parses_void_runit_run_scripts_binaries_and_dependencies`, `resolves_void_runit_services_from_proc_skipping_loggers_when_sv_status_denied`, `parses_root_runit_sv_status_output_and_plans_all_verbs_with_blast_radius`, `void_linux_runit_daemon_snippet_and_xbps_commands`

---

### 19. NVIDIA Driver VRAM Reservations & Missing DRM Usage Counters Must Never Imply 100% Free

- **OS Quirk / Trap:** Two Linux GPU telemetry sources silently over-report available VRAM if naively subtracted:
  1. Proprietary `nvidia-smi` reports `memory.total`, `memory.used`, and `memory.free` where `used + free < total` because the NVIDIA driver reserves several hundred MiB for firmware/page tables. Computing `available = total - used` invents ~400–600 MiB of phantom VRAM.
  2. Linux DRM drivers (such as Intel i915/xe or older amdgpu/nouveau setups) often expose `mem_info_vram_total` without `mem_info_vram_used`. Defaulting `used_bytes.unwrap_or(0)` turns an unmeasured GPU into a fabricated "100% free" pool.
- **Observed Live Symptom:** On `test-cachyos` (NVIDIA GeForce RTX 3050, `8192 MiB` total), `nvidia-smi` reported `7.6 GiB` free when idle due to ~400 MiB driver reservation. When running `s2 lan/all suitable inference vram=8GiB`, preserving `memory.free` and `reserved_mb` accurately classified `test-cachyos` as `busy` (`7.6 GiB < 8.0 GiB`) instead of falsely recommending it and OOM-crashing a model load.
- **Adapter Decision:** Tag every `MemoryPool` with `MemoryMeasurementKind` (`direct_free | computed_from_usage | os_budget | capacity_only`), `reported_free_mb`, `reserved_mb`, `measurement_source`, and `available_measured`. Keep `NvidiaGpuInfo.used_mb`/`free_mb` as `Option<u64>`, use `free_mb` directly when present (`direct_free` + `reserved_mb`), and enforce in `MemoryPool::from_measured` that `capacity_only` ALWAYS zeroes `available_mb` and sets `available_measured = false`.
- **Capability Handle:** `drm_vram`, `nvidia_vram`
- **Code & Test Anchor:**
  - `crates/s2-spec/src/domains.rs`: `MemoryMeasurementKind`, `MemoryEvidence`, `MemoryPool::from_measured`
  - `crates/s2-adapter-linux/src/memory.rs`: `parse_nvidia_smi_csv`, `memory_pools_from_nvidia_with_context`, `memory_pools_from_drm`

---

### 20. Universal Linux UTF-32 + VGA Console Buffers (`/dev/vcsa*` + `/dev/vcsu*`) & `root:tty` `0660` Permissions

- **OS Quirk / Trap:** Every modern Linux kernel (`>= 4.19`) exposes virtual consoles via both `/dev/vcsa<N>` (4-byte header `[rows, cols, cursor_x, cursor_y]` + 2-byte `(char, vga_attr)` cells) and `/dev/vcsu<N>` (4-byte little-endian UTF-32 Unicode code points), with active VT at `/sys/class/tty/tty0/active`. However, across distros these device nodes are `crw-rw---- root:tty`, so unprivileged users get `EACCES` until added to the `tty` group.
- **Observed Live Symptom:** Live probing across all 6 Linux distros in the test flotilla (CachyOS, Bluefin, Alpine, NixOS, Pop!_OS, Void) confirmed 100% presence of both `/dev/vcsa*` and `/dev/vcsu*` with `crw-rw---- root:tty` permissions, while `tty0/active` varied by distro (`tty1`, `tty7` on Void LightDM, `tty8` on Alpine).
- **Adapter Decision:** Implement pure-Rust `crates/s2-adapter-linux/src/console.rs` zipping `/dev/vcsa*` (dimensions, cursor, 16-color VGA attributes) with `/dev/vcsu*` (real UTF-32 Unicode characters) with clean 1-byte fallback. Report `system.console` at `TrustRing::Local` + `Secret` by default, list `system.console.vts` metadata even when unreadable (`readable: false`), and emit a read-only `priv-tty-console` item in `s2 setup --check` (`usermod -aG tty`, Alpine `addgroup`, or NixOS `users.users.<user>.extraGroups = [ "tty" ];`).
- **Capability Handle:** `linux/vcsa+vcsu` *(Tier-0 `system.console`)*
- **Code & Test Anchor:**
  - `crates/s2-spec/src/console.rs`: `ConsoleScreen`, `ConsoleVtRecord`, `format_vga_console_row`, `rasterize_console_rgb`
  - `crates/s2-adapter-linux/src/console.rs`, `crates/s2-adapter-linux/src/setup.rs`: `decode_vcsa_and_vcsu`, `probe_console_availability`, `priv-tty-console`

---

### 21. DRM Connector DPMS Sleep Capture Diagnostics & Multi-Distro Daemon Detach (`setsid` / BusyBox `killall`)

- **OS Quirk / Trap:** When a connected DRM output enters DPMS `Off`/`Standby`/`Suspend` (`/sys/class/drm/card*-*/dpms`) or a Wayland session locks (`loginctl LockedHint=yes`), Wayland compositors such as `cosmic-comp` halt frame presentation and screenshot tools time out with opaque errors. Additionally, BusyBox on Alpine lacks `pkill -x` (requiring `killall s2`), and SSH daemon launches without `setsid` + closed fds can hold remote SSH pipes open.
- **Observed Live Symptom:** On `test-popos` (Pop!_OS COSMIC), `HDMI-A-2` entering DPMS `Off` caused `cosmic-screenshot` to time out after 6s; during fleet rollout on `test-alpine`, `pkill -x s2` failed silently under BusyBox leaving the previous daemon PID bound to port `7722`.
- **Adapter Decision:** Added pure-Rust `probe_drm_display_power` (`/sys/class/drm/card*-*/status` + `dpms`) and `diagnose_display_capture_failure` (with `loginctl LockedHint`) wired into `desktop/mod.rs`'s central capture dispatcher so sleeping/locked displays always report exact root causes instead of generic timeouts. Standardize Linux remote daemon restarts on `setsid ... >/tmp/s2-serve.log 2>&1 </dev/null &` and BusyBox-safe `killall s2` on Alpine.
- **Capability Handle:** `linux_display_subadapters`, `system.display.virtual`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/desktop/mod.rs`: `probe_drm_display_power`, `diagnose_display_capture_failure`, `probe_virtual_display_runtimes`
  - Unit tests: `probe_drm_display_power_classifies_sleeping_awake_and_disconnected_outputs`, `probe_virtual_display_runtimes_follows_native_first_priority`

---

### 22. Ubuntu 24.04 `snapd.service` `SuccessExitStatus=42` & `Result=success` Clean Idle Exit

- **OS Quirk / Trap:** On Ubuntu 24.04 Server (and any systemd unit declaring `SuccessExitStatus=`), `snapd.service` sets `SuccessExitStatus=42` and intentionally exits with status `42` when idle with zero snaps installed, waiting on `snapd.socket`. `systemctl show` reports `ExecMainStatus=42` alongside `Result=success`, `ActiveState=inactive`, and `SubState=dead`.
- **Observed Live Symptom:** On a clean Ubuntu 24.04.5 LTS install (`test-ubuntu`), `s2 doctor` flagged `snapd` as `[WARNING] [SERVICE_NOT_CRASHED] Autostart service snapd is down with non-zero exit_code=42`, turning a completely healthy host into `ATTENTION (1 anomaly)`.
- **Adapter Decision:** Include `Result` in `SYSTEMD_SHOW_PROPS` (zero extra subprocesses) and treat non-zero `ExecMainStatus` as a clean exit (`exit_code = 0`) whenever `Result=success` and `ActiveState != "failed"`, while continuing to flag genuinely failed units (`Result=exit-code` / `signal` / `ActiveState=failed`). Clean Ubuntu 24.04.5 LTS now audits at `OK (0 anomalies)` across 211 entities.
- **Capability Handle:** `systemd`
- **Code & Test Anchor:**
  - `crates/s2-adapter-linux/src/services.rs`: `SYSTEMD_SHOW_PROPS`, `SystemdShowProps::result`, `systemd_props_to_records`
  - Unit test: `ubuntu_snapd_success_exit_status_42_with_result_success_is_not_crashed`
