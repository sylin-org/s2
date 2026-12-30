# Linux adapter lessons and capability decisions (`s2-adapter-linux`)

The [provider modules](../../crates/s2-adapter-linux/src/) implement the [context traits](../../crates/s2-engine/src/adapter/platform/). Start with `probe.rs` for desktop detection, `command.rs` for bounded subprocesses and `clock.rs` for time sources. Keep the static musl build independent of desktop libraries.

The observations below record specific configurations. Use the [resource manifest](../namespaces/MANIFEST.md) to find the current address and [the playbook](ADAPTER_PLAYBOOK.md) to reproduce a finding.

- Adapter ID: `linux/procfs+sysfs+<systemd|openrc|runit>`
- Execution approach: `#![forbid(unsafe_code)]` pure Rust parsing over `/proc` and `/sys` with zero-subprocess cold paths, external probes run only when hardware vendor IDs require them, and static `x86_64-unknown-linux-musl` distribution.
- Verified hardware targets:
  - `node-cachyos`: CachyOS desktop, `systemd`, KDE Plasma 6 (Wayland), PipeWire, Btrfs 7-subvolume root (`/dev/sda2`), NVIDIA GeForce RTX 3050 (8 GiB), GLIBC 2.44
  - `node-bluefin`: Bluefin 44 (Fedora Silverblue Atomic / immutable `composefs`), `systemd`, GNOME Wayland (`Gateway 2000 22" 1920x1080@60`), PipeWire, `wl-clipboard`, `chronyc`, `ffmpeg`
  - `node-alpine`: Alpine Linux v3.24, `OpenRC` (`supervise-daemon`), KDE Plasma 6 (Wayland, `HDMI-A-1 1920x1080@60`), `dbus-run-session`, BusyBox `ntpd`, `musl` (no `ffmpeg` or ImageMagick)
  - `node-nixos`: NixOS 26.11 (Zokor), non-FHS `/nix/store` bind mount + `/etc/zoneinfo`, `systemd 262.2` + `dbus-broker` + `systemd-timesyncd`, declarative default-deny `firewall.service`, Wyse 5070 Pentium J5005, headless (`No Desktop`)
  - `node-popos`: Pop!_OS 24.04 LTS, System76 COSMIC Wayland (`cosmic-comp`, `cosmic-randr`, `cosmic-screenshot`, layered RON `cosmic-config`), PipeWire/WirePlumber, Wyse 5070 Pentium J5005, no `ffmpeg`, Koi mesh (`https://s2.node-popos.internal`)
  - `void` (`node-void`): Void Linux, `runit` (`runsvdir`/`runsv`, `0700 root:root` supervise dirs), Xfce/X11 (`DP-2 1366x768@60`), PipeWire/Pulse, `chronyd`, `ffmpeg`, Wyse 5070 Pentium J5005
  - `node-debian-srv`: Debian 13 server, Intel Core i5-13500, `systemd`, LVM `dm-0` over NVMe (`CT500P5PSSD8`), root-owned MongoDB on `tcp/27017`, GLIBC 2.41
  - `node-debian-tc`: Dell Wyse 5070 thin client, Intel Pentium Silver J5005, LVM `dm-0` over 64 GB SATA flash, headless low-power Stone (Debian 13)

## Capability handle map

Declared cold (no hardware probing) in `crates/s2-adapter-linux/src/identity.rs`:

| Capability handle | Advertising status | Subsystem / scope |
| :--- | :--- | :--- |
| `procfs` | Advertised (`identity.rs`) | `/proc/meminfo`, `/proc/mounts`, `/proc/stat`, `/proc/<pid>/*` zero-`unsafe` collectors (`host.rs`, `memory.rs`, `storage.rs`, `processes.rs`) |
| `sysfs_pci_usb` | Advertised (`identity.rs`) | `/sys/bus/pci`, `/sys/bus/usb`, `/sys/block`, PCIe/USB link bottleneck synthesis (`devices.rs`) |
| `drm_vram` | Advertised (`identity.rs`) | `/sys/class/drm/card*/device/mem_info_vram_*` (AMD `amdgpu`) and `lmem_*` (Intel `i915`/`xe`) VRAM/GTT telemetry (`memory.rs`) |
| `systemd` / `openrc` / `runit` | Advertised (`identity.rs`, passive path-detected) | Tri-init support (`systemd`, `OpenRC`, `runit`) for services, dependency graphs, dry-run plans, and post-condition convergence (`services.rs`) |
| `proc_net_sockets` | Advertised (`identity.rs`) | `/proc/net/{tcp,tcp6,udp,udp6}` little-endian hex decoding, IPv4-mapped IPv6 normalization, inode-to-PID correlation (`sockets.rs`) |
| `procfs_storage_dedup` | Advertised (`identity.rs`) | Canonical block-source mount deduplication for Btrfs subvolumes and bind mounts (`storage.rs`) |
| `sysfs_dm_slaves` | Advertised (`identity.rs`) | Recursive `/sys/block/dm-*/slaves/` and `md*/slaves/` physical bus and model resolution (`storage.rs`, `devices.rs`) |
| `nvidia_vram` | Advertised (`identity.rs`, conditional on PCI `0x10de`) | PCI `0x10de`-gated `nvidia-smi` VRAM probe and companion `.1` GPU HDMI audio suppression (`memory.rs`, `devices.rs`) |
| `linux_display_subadapters` | GUI sub-adapters (`desktop/`) | Independent `LinuxDesktopAdapter` modules (`desktop/{gnome,kde,cosmic,hyprland,wlroots,x11,headless}.rs`) owning monitors, capture, and appearance (`desktop/mod.rs`) |
| `linux_dbus_portal` | Ledger handle (facet of `system.display.capture`) | Pure-Rust `#![forbid(unsafe_code)]`, zero-dep D-Bus wire protocol v1 client over `UnixStream` (`EXTERNAL` SASL auth, `Hello`, `AddMatch`, unicast `Request.Response`) (`desktop/dbus_portal.rs`) |
| `linux_media_pipeline` | Media encoders (`as mp4`/`aac`/`mp3`/`wav`) | Pure-Rust `Fmp4Muxer` + `WavEncoder` paired with low-latency `ffmpeg` H.264/AAC/MP3/decode ladder and pure-Rust PPM P6 decoder (`media.rs`) |
| `linux_push_events` | stream (`system.events`) | `#![forbid(unsafe_code)]` `pactl subscribe` audio topology push bridge into the `SystemEventRecord` bus (`events.rs`) |

## Machine audio and active desktop sessions

For a machine registration, the [audio session selector](../../crates/s2-adapter-linux/src/audio/session.rs) checks root-owned logind or elogind seat and session records. It requires a single seat, a matching active local X11 or Wayland user, a private runtime directory and a socket owned by that user. Greeters, ambiguous seats and missing endpoints do not qualify. Helpers run with the session UID and GID and a clean environment. The daemon never borrows a cookie or changes socket permissions.

Device reads, control previews and actions, subscriptions and capture use the same selection. Helpers recheck the session before launch. A session change invalidates the cached probe and stops active capture and event helpers. Existing trust rings still apply. No background session agent is installed. Test with `s2 playback.inventory`, `s2 get playback.volume` and `s2 plan set playback.muted toggle` against the managed server. The login CLI runs in its own session.

If inventory is unavailable, check the local desktop first. An ALSA card or PCM node alone cannot supply a session endpoint. Check the active user's `wpctl status` or `pactl list short sinks` and confirm the corresponding client is on the service PATH. On Alpine, `pulseaudio-utils` supplies `pactl`. The [Guix service](../../packaging/guix/s2.scm) includes the PulseAudio tools through a store reference. It leaves the user's choice of sound server unchanged. A machine service must never attach to a greeter socket or start a root sound server.

## Guix System and GNU Shepherd

When PID 1 is `shepherd`, the [Shepherd adapter](../../crates/s2-adapter-linux/src/services/shepherd.rs) reads `/run/current-system/profile/bin/herd -n 0 -s /var/run/shepherd/socket -- detailed-status` in the C locale. Use the system daemon or a caller with permission to read this socket. The adapter never elevates the caller or falls back to the per-user Shepherd. An inaccessible socket returns `capability_unavailable` with a process inventory hint.

Shepherd emits multi-line native records. The adapter decodes those blocks and resolves required provision names to primary service IDs before LinqR applies row filters and projections. One bounded call covers the whole graph. A missing state, duplicate provision, incomplete block or invalid PID fails the read. Command lines, running values and log paths stay out of the response.

An active timer can be up without a PID. Stopped one-shots remain down. Enabled maps to `manual` because eligibility alone cannot establish boot activation. Only an explicit main PID enables process enrichment. Use `s2 service.inventory select id,status,pid,depends_on_count` and `s2 doctor` for validation. Guix System owns the persistent service declaration.

The five service verbs use bounded `herd` calls on the system socket. The adapter checks the canonical provision and uses separate arguments after `--`. The Shepherd root service, reserved names and unsafe arguments are excluded. Use `substrate.restart` for the serving process itself. Normal service commands return a plan, an already-satisfied result or a dispatch result with fresh readback. A restart of a service with a main PID requires a different PID. The executable path comes from the running process and can disappear on stop or appear on start. Two known paths must agree.

Runtime `enable` and `disable` affect Shepherd eligibility. Receipts use `enabled` and `disabled` for those verbs. Inventory still uses `manual` for an enabled service with unknown boot activation. Use Guix System configuration for changes that must survive reconfiguration or reboot.

The [packaged service](../../packaging/guix/s2.scm) sets `S2_STARTUP_SCOPE=machine`. The [restart provider](../../crates/s2-adapter-linux/src/substrate.rs) checks the system socket for the running, enabled `s2` provision, verifies the machine marker and matches the executable. The daemon must match its registered main PID. The privileged one-shot CLI also supports managing that daemon from the same installed executable. An unrelated foreground server cannot claim this registration. A detached helper waits 500 ms for the receipt, checks that Shepherd still reports the pinned PID and requests a restart. Confirm readiness with a new PID and an API read. The packaged HTTP server remains read-only.

## Recorded lessons

### 1. Btrfs multi-subvolume mounts inflating storage 7x

- OS quirk / trap: Linux distributions using Btrfs (such as CachyOS, Arch, and Fedora) mount multiple subvolumes (`/@`, `/@home`, `/@root`, `/@srv`, `/@cache`, `/@log`, `/@tmp`) as separate rows in `/proc/mounts`, all backed by the same partition (`/dev/sda2`). Both `df -Pk` and `statvfs` report the entire backing partition capacity on every subvolume mount point.
- Observed live symptom: on `node-cachyos` (7 Btrfs subvolumes on one `484 GB` `/dev/sda2` SSD), summing parsed `/proc/mounts` rows inflated total host storage 7x from `484 GB` to `3.24 TB` and filled `s2 storage.volume.inventory` with seven identical capacity rows.
- Adapter decision: canonicalize `/dev/*` mount source paths (`canonical_mount_source`) and group mounts by canonical backing device (`deduplicate_mounts`). Keep `"/"` when present (otherwise the shortest mount path for non-root bind mounts), compute total capacity once per backing device, and preserve subvolume visibility through `format_volume_label`, which annotates `(btrfs: 7 subvols)` (or `(<fs>: <N> mounts)` for bind-mounted ext4/xfs volumes).
- Capability handle: `procfs_storage_dedup` *(refined facet of `procfs`)*
- Code and test anchor:
  - `crates/s2-adapter-linux/src/storage.rs`: `canonical_mount_source`, `deduplicate_mounts`, `format_volume_label`, `read_storage_volumes`
  - Unit test: `deduplicates_btrfs_subvolumes_sharing_same_block_device`

### 2. LVM / `dm-0` root filesystems masking physical NVMe and SATA drives as `virtual_bus`

- OS quirk / trap: standard Debian/Ubuntu/RHEL LVM and LUKS root layouts mount `/` from `/dev/mapper/<vg>-<lv>`, which resolves to `/dev/dm-0`. In sysfs, `/sys/block/dm-0` resolves under `/sys/devices/virtual/block/dm-0`, hiding the underlying physical NVMe or SATA disk and its `device/model` string.
- Observed live symptom: on `node-debian-srv` (NVMe `CT500P5PSSD8`) and `node-debian-tc` (64 GB SATA flash), direct sysfs inspection classified the root volume as `bus: virtual_bus` (or `raid`) with label `dm-0` instead of its `nvme` or `sata` hardware bus and drive model, and broke `disk -> storage/root` cross-domain exports.
- Adapter decision: when a base block device starts with `dm-` or `md`, recursively traverse `/sys/block/<dev>/slaves/` up to depth 4 (`resolve_slave_block_device`) with a cycle guard, stripping partition suffixes (`nvme0n1p3` to `nvme0n1`, `sda3` to `sda`) to reach the physical disk across both single-hop LVM and multi-hop LUKS+LVM stacks. Apply the same slave resolution in `devices.rs` so physical disks export `storage/root`.
- Capability handle: `sysfs_dm_slaves` *(refined facet of `sysfs_pci_usb`)*
- Code and test anchor:
  - `crates/s2-adapter-linux/src/storage.rs`: `resolve_slave_block_device`, `resolve_block_info`
  - `crates/s2-adapter-linux/src/devices.rs`: `scan_sysfs_devices_with_nvidia` (block export indexing)
  - Unit test: `resolves_lvm_dm_slaves_to_physical_nvme_and_sata_devices`

### 3. Proprietary NVIDIA drivers omit DRM VRAM sysfs and expose duplicate `.1` GPU HDMI audio functions

- OS quirk / trap: two Linux discrete GPU behaviors compound on NVIDIA systems:
  1. Unlike AMD `amdgpu` (`/sys/class/drm/card*/device/mem_info_vram_total`) and Intel `i915`/`xe` (`lmem_total_bytes`), the proprietary NVIDIA Linux kernel driver (`0x10de`) does not publish VRAM capacity or usage in DRM sysfs.
  2. Multi-function PCIe GPUs expose a companion HDMI/DP audio controller on function `.1` (`0000:01:00.1`) sharing the same physical PCIe slot and link width/speed as GPU function `.0` (`0000:01:00.0`).
- A GPU can expose a PCI function and dedicated memory without DRM memory counters. Match NVIDIA samples by PCI domain, bus, device and function. Reserve DRM indices before assigning fallback indices to GPUs without a DRM card. Keep the existing GPU audio companion exclusion.
- Use a single bounded `nvidia-smi` query only on hosts with an NVIDIA PCI function. Missing utilization stays unknown even when VRAM data is available. The reported free memory can exclude driver reservations.
- See [memory.rs](../../crates/s2-adapter-linux/src/memory.rs) and [devices.rs](../../crates/s2-adapter-linux/src/devices.rs). The tests `unbound_gpu_indices_do_not_alias_drm_cards` and `mixed_pci_accelerators_keep_function_scoped_activity_and_ids` cover independent devices.

#### PCIe links on power-managed accelerators

For each PCI function, [the PCIe probe](../../crates/s2-adapter-linux/src/devices/pcie.rs) resolves the endpoint's sysfs path and reads the adjacent bridge. A separate switch uplink carries traffic for multiple endpoints and has its own negotiation. S² describes the endpoint link. Its nominal rates do not measure application throughput.

- `bus.speed_mbps` reflects the current generation and negotiated width, including at idle. `bus.max_mbps` is an upper bound. Combine generation and lane limits independently before computing bandwidth. Apply firmware `of_node/num-lanes` limits where available.
- A slot designation, advertised width and current lane count describe different things. If an accelerator negotiates fewer lanes and firmware cannot establish wiring, `link_detail` records the uncertainty. A lower lane count alone cannot prove a fault.
- GPUs, PCI processing accelerators, coprocessors and Linux accel devices can reduce their link speed at idle. A powered device can still be idle. Check per-function utilization and runtime suspension. A busy sample with a known port can establish a generation shortfall, or a width shortfall with firmware evidence. `bus.bottlenecked=false` means no confirmed shortfall in this sample. It does not certify that all lanes work.
- Compare `s2 device.inventory`, `s2 gpu.inventory` and `s2 doctor` at idle and during a separately initiated workload. The probe runs on demand and never generates load. Native sysfs decoding and PCI link judgments belong in the adapter. LinqR handles filtering, projection and ordering of the resulting records.
- [Regression fixtures](../../crates/s2-adapter-linux/src/devices/pcie/tests.rs) cover independent port limits, missing and inconsistent evidence, idle samples, firmware wiring and actionable shortfalls under load.

**Live validation on Ubuntu 26.04.1 LTS, x86-64**. With NVIDIA driver 620.85.02, the discrete GPU advertised Gen4 ×16 and its upstream port advertised Gen3 ×16. The same device went from Gen1 ×8 at idle to Gen3 ×8 during a 40-second CUDA workload and returned through Gen2 ×8 to Gen1 ×8. All 39 loaded samples agreed on Gen3 ×8 at both ends. Firmware supplied no lane count, so the advertised ceiling stayed at 128,000 Mbps and the wiring remained unverified.

The CLI, local HTTP endpoint and fleet inventory agreed at idle and under load. The watch retained one device ID throughout. Neither the health report nor the filtered inventory flagged a shortfall. The integrated GPU retained a separate ID with no PCIe speed or dedicated VRAM attributed to it. Fixtures cover multiple discrete accelerators and NPUs.

### 4. Unprivileged `/proc/<root-pid>/fd/*` blocks mapping root listening sockets to owning PIDs

- OS quirk / trap: Linux exposes every host TCP/UDP socket and its kernel inode world-readably in `/proc/net/{tcp,tcp6,udp,udp6}`, but mapping that inode back to an owning process requires reading `/proc/<pid>/fd/*` symlinks (`socket:[<inode>]`). The kernel rejects `read_dir` and `read_link` with `EACCES` for processes owned by another UID (such as `root` or `mongodb`).
- Observed live symptom: running `s2 socket.inventory` as an unprivileged user on `node-debian-srv` detected MongoDB listening on wildcard `0.0.0.0:27017` (triggering `SENSITIVE_PORT_EXPOSURE` in `s2 doctor`), but could not inspect `/proc/<mongod-pid>/fd/*`. Reporting unresolved ownership as `pid: 0` confuses an inaccessible root daemon with kernel `PID 0`.
- Adapter decision: keep unmapped sockets (security exposure auditing must remain accurate under standard user tokens) and never fabricate ownership. Unresolvable socket ownership due to caller privilege boundaries is represented honestly as `pid: null` (`Option<u64>::None`, `process_name: "unprivileged"`) in `bind_sockets_with_inodes`, while `services.rs` skips unresolved sockets during socket-to-service joins.
- Capability handle: `proc_net_sockets`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/sockets.rs`: `parse_proc_net_table`, `scan_proc_socket_inodes`, `bind_sockets_with_inodes`, `decode_proc_ipv4_hex`, `decode_proc_ipv6_hex`
  - Unit tests: `decodes_proc_net_tcp_hex_and_synthesizes_exposure`, `decodes_ipv6_and_ipv4_mapped_addresses_and_inode_links`

### 5. Dual init-system support (`systemd` vs. `OpenRC`) and static `x86_64-musl` eliminating GLIBC drift

- OS quirk / trap: Linux fleets break two common assumptions at once:
  1. Workstations and Debian/Arch servers run `systemd` (`systemctl list-units`, `systemctl show`), while lightweight Alpine edge Stones run `OpenRC` (`rc-status -a`, `rc-service`, `rc-update`, `/etc/runlevels/*`, and `/etc/init.d/<svc>` `depend() { need ...; use ...; }` scripts).
  2. Dynamically linked `x86_64-unknown-linux-gnu` binaries built on rolling-release hosts (CachyOS `GLIBC 2.44`) refuse to start on Debian 13 (`GLIBC 2.41`) or Alpine (`musl`) with dynamic linker symbol errors.
- Observed live symptom: copying a dynamically linked Linux binary from `node-cachyos` (GLIBC 2.44) to `node-debian-srv` or `node-debian-tc` (Debian 13, GLIBC 2.41) failed immediately at startup (`version 'GLIBC_2.44' not found`), and `systemd`-only logic broke Alpine OpenRC targets.
- Adapter decision:
  1. Detect the host supervisor passively without subprocesses in `InitSystem::detect()` (`/run/systemd/system` maps to `systemd`, `/run/openrc` or `/sbin/rc-service` maps to `openrc`), advertise the active capability handle cold in `AdapterInfo.capabilities`, and dispatch into pure parsers and dry-run/convergence plans (`build_service_verb_plan`).
  2. Build and ship Linux fleet binaries statically linked against `x86_64-unknown-linux-musl`, so one portable binary runs identically across CachyOS (`GLIBC 2.44`), Debian 13 (`GLIBC 2.41`), and Alpine (`musl`) without shared-library drift.
- Capability handle: `systemd` / `openrc`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/identity.rs`: `InitSystem::detect`, `InitSystem::detect_from_paths`, `build_adapter_info`
  - `crates/s2-adapter-linux/src/services.rs`: `parse_systemd_list_units`, `parse_systemd_show`, `systemd_props_to_records`, `parse_openrc_status`, `parse_openrc_init_script_deps`, `openrc_rows_to_records`, `build_service_verb_plan`, `execute_service_verb`
  - Unit tests: `builds_adapter_info_for_systemd_and_openrc`, `parses_systemd_list_units_including_failed_bullet`, `parses_systemd_show_builds_dependencies_and_dry_run_plan`, `parses_openrc_status_deps_and_dry_run_plan`

### 6. Linux desktop compositor fragmentation (KDE Plasma 6, GNOME Wayland, wlroots/Hyprland, X11, headless)

- OS quirk / trap: Linux has no single universal display server or monitor/capture API. Each desktop stack uses its own protocol: Hyprland (`hyprctl monitors -j` + `grim`), KDE Plasma 6 (`kscreen-doctor -j` + `spectacle -b -n -f -o`), wlroots/Sway (`wlr-randr` + `grim`), GNOME Wayland (`org.gnome.Mutter.DisplayConfig` + `xdg-desktop-portal`), X11 (`xrandr` + `ffmpeg -f x11grab`), and headless thin clients (no graphical session).
- Observed live symptom: before adding compositor sub-adapters, `node-bluefin` (Bluefin 44 GNOME Wayland with a live `Gateway 2000 22" 1920x1080@60` on `HDMI-1`) and `node-cachyos` (CachyOS KDE Plasma 6) reported zero monitors and failed `display.capture`, whereas `node-debian-tc` (headless Debian 13) needed to omit display capabilities cleanly instead of failing noisily.
- Adapter decision: build a composable Linux display sub-adapter ladder that probes the active graphical stack (`hyprctl`, `kscreen-doctor -j`, `wlr-randr`, `org.gnome.Mutter.DisplayConfig` GVariant parser, `xrandr`) and pairs each compositor with its native capture path (`grim`, `spectacle` with `.ppm` direct fast-path and `.png` fallback, pure-Rust D-Bus `xdg-desktop-portal`, `ffmpeg -f x11grab`). On headless machines (`node-debian-tc`), `s2 capability.inventory` omits `system.display.*` and `system.audio.*` (11/11 headless capabilities) and returns sibling-hinted `capability_unavailable` errors.
- Capability handle: `linux_display_subadapters`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/desktop/{mod,hyprland,kde,wlroots,gnome,x11,headless}.rs`: `LinuxDesktopAdapter`, `resolve_desktop`, `all_desktop_adapters`, `parse_hyprctl_monitors_json`, `parse_kscreen_doctor_json`, `parse_wlr_randr_output`, `parse_mutter_display_config`, `parse_xrandr_output`, `capture_wayland_spectacle`
  - Unit tests: `resolve_desktop_dispatches_each_stack_and_all_desktop_adapters_is_deterministic`, `parse_kscreen_doctor_json_handles_multi_monitor_empty_and_inactive_outputs`, `parse_mutter_display_config_parses_bluefin_single_and_multi_monitor`, `headless_degradation_omits_display_capabilities_and_returns_clean_errors`

### 7. GNOME 41+ `Shell.Screenshot` lockdown and `xdg-desktop-portal` unicast `Request.Response`

- OS quirk / trap: GNOME 41+ restricts `org.gnome.Shell.Screenshot` with `AccessDenied`, pushing capture onto `org.freedesktop.portal.Screenshot.Screenshot`. `xdg-desktop-portal` delivers the completion signal (`org.freedesktop.portal.Request.Response`) unicast exclusively to the caller's unique D-Bus connection name (such as `:1.175`). Spawning two separate CLI processes (`gdbus monitor` and `gdbus call`) opens two independent D-Bus connections, so `gdbus monitor` never receives `gdbus call`'s unicast reply (and modern `dbus-broker` ignores non-matching eavesdropping). Portal screenshots also write a temporary PNG under `~/Pictures/`, and cancelling a multi-frame stream mid-flight can leave an in-flight 0-byte placeholder file.
- Observed live symptom: on `node-bluefin` (Bluefin 44 / `dbus-broker`), `org.gnome.Shell.Screenshot` returned `AccessDenied`, and a two-process `gdbus monitor` + `gdbus call` harness timed out after 4s even though GNOME had already written a `2.8 MiB` PNG (`~/Pictures/Screenshot-3.png`). Switching to a single persistent Unix-socket connection delivered the `Response` signal in `~819 ms`.
- Adapter decision: write a self-contained, `#![forbid(unsafe_code)]`, zero-dependency D-Bus wire protocol v1 client (`mod dbus_portal` over `std::os::unix::net::UnixStream`) using `EXTERNAL` SASL auth (`\0AUTH EXTERNAL <hex(ascii_uid)>\r\n`) on one connection: `Hello`, `AddMatch` (covering both `dbus-broker` and classic `dbus-daemon`), `org.freedesktop.portal.Screenshot.Screenshot` (`{'interactive': <false>}`), wait for the matching unicast `Request.Response`, and clean up the temporary PNG with RAII `RemoveFileOnDrop`. Verified live on `node-bluefin`: `display.preview` (320x180 PNG), `display.capture width=640` (640x360 PNG), MJPEG stream, and live `display.capture + playback.samples as mp4` (`ffprobe`-verified 640x360 H.264 + 48 kHz stereo AAC). *(Next step for 30-60 Hz continuous GNOME streaming without disk writes: `org.freedesktop.portal.ScreenCast` + PipeWire video stream.)*
- Capability handle: `linux_dbus_portal`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/desktop/dbus_portal.rs`: `parse_dbus_unix_socket_path`, `encode_dbus_external_auth`, `build_portal_screenshot_call`, `parse_dbus_message`, `parse_portal_response_body`, `capture_via_xdg_portal` (`desktop/mod.rs`: `RemoveFileOnDrop`)
  - Unit tests: `parse_dbus_unix_socket_path_handles_standard_guid_percent_encoded_lists_and_ignores_others`, `encode_dbus_external_auth_encodes_ascii_decimal_uid_as_hex`, `build_portal_screenshot_call_frames_and_aligns_wire_protocol_v1_cleanly`, `parse_dbus_message_header_and_body_handles_le_be_bluefin_response_and_errors`

### 8. SSH and background daemon sessions missing `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR`, and `DBUS_SESSION_BUS_ADDRESS`

- OS quirk / trap: non-interactive SSH shells and background `s2 serve` daemons do not inherit desktop environment variables (`WAYLAND_DISPLAY`, `DISPLAY`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`), so `gsettings`, `kscreen-doctor`, `wl-paste`, and session D-Bus connections fail or misclassify an active desktop host as headless TTY.
- Observed live symptom: over SSH on `node-bluefin` and `node-cachyos`, `s2 appearance` initially fell back to `linux/tty-ansi` instead of `linux/gnome-gsettings`, and `s2 display.inventory` returned 0 rows until the Wayland and D-Bus env vars were exported manually.
- Adapter decision: passively discover the active user's runtime sockets (`/run/user/<uid>/wayland-*`, `/tmp/.X11-unix/X*`, `/run/user/<uid>/bus`) in `discover_linux_display_env` / `display_child_env` and pass them to graphical sub-commands (`gsettings`, `gdbus`, `kscreen-doctor`, `spectacle`, `wl-paste`) and the pure-Rust D-Bus client. Verified live on `node-bluefin`: `s2 display.inventory` and `s2 appearance` (`linux/gnome-gsettings`) work over bare SSH without manual exports.
- Capability handle: `linux_display_subadapters`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/desktop/mod.rs`: `detect_display_env`, `display_child_env`, `run_display_cmd`
  - `crates/s2-adapter-linux/src/command.rs`: `run_cmd_capture_bounded_with_env` (`gsettings` and `wl-paste` session propagation)
  - Unit test: `display_session_socket_and_crop_helpers_are_deterministic`

### 9. `ffmpeg` `rawvideo` pipe demuxer buffering empty SPS/PPS on low-FPS VFR streams

- OS quirk / trap: when feeding low-FPS live frames (such as `every .5s` or static-image `watch 'cover.ppm' + playback.samples as mp4` at 1-2 Hz) into `ffmpeg -f rawvideo -r 1 -c:v libx264`, `ffmpeg`'s rawvideo demuxer and `libx264` lookahead buffer ~5 frames before emitting the initial Annex-B SPS/PPS NAL units needed to construct the ISO BMFF `avcC` init segment.
- Observed live symptom: on `node-cachyos` (CachyOS) and `node-bluefin`, low-rate MP4 pipelines produced zero `avcC` bytes or stalled waiting for SPS/PPS on short captures.
- Adapter decision: pass `-fflags +nobuffer -flags low_delay -flush_packets 1`, clamp the internal pipe demuxer rate to `gop.max(15)` (while keeping true variable frame durations inside S²'s pure-Rust `Fmp4Muxer`), and bootstrap up to 3 warm-up frames in `FfmpegH264Encoder::open()` so SPS/PPS and `avcC` are populated before frame 0. Verified live via `ffprobe` on both `node-cachyos` and `node-bluefin` (`h264` + `aac` 48 kHz stereo).
- Capability handle: `linux_media_pipeline`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/media.rs`: `FfmpegH264Encoder`, `build_ffmpeg_h264_args`, `extract_h264_chunk`, `strip_adts_frames`
  - Unit tests: `command_builders_h264_aac_mp3_args`, `extract_h264_chunk_populates_sps_pps_and_builds_avcc`, `strip_adts_frames_multi_frame_back_to_back`

### 10. Immutable atomic distros (`composefs` / `ostree` on Bluefin) and cross-distro `musl` fleet parity

- OS quirk / trap: immutable Fedora Atomic and Bluefin workstations mount `/` as a read-only `composefs` overlay backed by `ostree` with `/var/home` bind mounts, alongside `chronyc`, `wl-clipboard`, and PipeWire. Meanwhile rolling CachyOS (`GLIBC 2.44`), Debian 13 (`GLIBC 2.41`), and Alpine (`musl`) diverge in shared libraries and userland tools.
- Observed live symptom: one stripped `14 MiB` `x86_64-unknown-linux-musl` binary built on `node-cachyos` ran identically across all three Linux classes with no dependency issues:
  - `node-bluefin` (Bluefin 44 Immutable, GNOME Wayland): 29/29 capabilities, live `Gateway 2000 22"` monitor, GNOME `gsettings`, pure-Rust D-Bus Wayland capture, PipeWire spectrum/WAV/AAC/MP3/MJPEG/A+V fMP4, and remote LAN `HTTP 403 policy_denied` enforcement on `local`-only `display.capture`.
  - `node-cachyos` (CachyOS, KDE Plasma 6, RTX 3050): 26/26 capabilities, NVIDIA VRAM, PipeWire spectrum/WAV/AAC/MP3, `cover.ppm + playback.samples as mp4`, Koi HTTPS (`https://s2.node-cachyos.internal`).
  - `node-debian-tc` (Debian 13 headless thin client): 11/11 headless capabilities (`linux/tty-ansi`, `linux/timedatectl`), sibling-hinted refusal on `audio` and `display.capture`, protobuf/CBOR, `watch events`, `watch metric.inventory`.
- Adapter decision: standardize Linux fleet distribution on static `x86_64-unknown-linux-musl` builds plus runtime capability probing (no compile-time distro forks) and enforce strictest-ring `min(ring(source_i))` trust policy across composed multi-track pipelines so `local`-only capabilities (`display.capture`, `audio.recording.inventory`, `system.file.read`) do not leak over LAN `s2 serve`.
- Capability handle: `procfs_storage_dedup`, `linux_display_subadapters`, `linux_dbus_portal`, `linux_media_pipeline`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/probe.rs`: `LinuxNamespaceProbe` and `crates/s2-adapter-linux/src/capabilities.rs`
  - `crates/s2-spec/src/policy.rs` and `crates/s2-media/src/pipeline/mod.rs`: `CapabilityPolicy`, strictest-ring pipeline composition
  - Unit tests: `honest_capability_lattice_headless_vs_desktop`, `headless_s2_engine_returns_sibling_hint_and_reads_clock_and_tty_appearance`

### 11. `gsettings` shadowing KDE Plasma 6 over bare SSH and Plasma 6 `ColorSchemeHash`

- OS quirk / trap: on KDE Plasma 6 distros (such as CachyOS and Arch), GTK dependencies install `gsettings` alongside `kreadconfig6`. Over bare SSH or inside a background `s2 serve` daemon where `XDG_CURRENT_DESKTOP` is unset, preferring `gsettings` over KDE tools hijacks `system.appearance` and returns stale GNOME defaults (`adwaita-d.jxl`, `#023c88`). Plasma 6 also often writes `ColorSchemeHash=` under `[General]` in `~/.config/kdeglobals` without a plain `ColorScheme=` key.
- Observed live symptom: on `node-cachyos` (CachyOS KDE Plasma 6), bare-SSH `s2 appearance` reported `backend=linux/gnome-gsettings` with GNOME Adwaita defaults instead of KDE's CachyOS wallpaper (`/usr/share/wallpapers/cachyos-wallpapers/north.png`) and dark Breeze/CachyOS window colors (`32,35,38` / `252,252,252`).
- Adapter decision: when `XDG_CURRENT_DESKTOP` is unset, passively scan `/proc/<pid>/comm` (`detect_running_desktop_from_proc` / `infer_desktop_from_process_names`) for live compositor processes (`plasmashell`/`kwin_wayland` for `KDE`, `gnome-shell` for `GNOME`, `Hyprland` for `Hyprland`, `sway` for `sway`) without spawning subprocesses. For `KdePlasma`, when `ColorScheme` is empty, derive `dark`/`light` from `[Colors:Window] BackgroundNormal` BT.709 luminance (`infer_theme_from_rgb_hex`). Verified live on `node-cachyos`: bare-SSH `s2 appearance` reports `backend=linux/kde-plasma`, `background.image=/usr/share/wallpapers/cachyos-wallpapers/north.png`, `background.color=#202326`, `foreground.color=#fcfcfc`, `theme=dark`.
- Capability handle: `linux_display_subadapters` *(KDE Plasma 6 appearance facet)*
- Code and test anchor:
  - `crates/s2-adapter-linux/src/probe.rs`: `infer_desktop_from_process_names`, `detect_running_desktop_from_proc`
  - `crates/s2-adapter-linux/src/desktop/kde.rs`: `KdePlasmaDesktop`, `infer_theme_from_rgb_hex`
  - Unit test: `passive_proc_desktop_inference_prevents_gsettings_shadowing_kde_plasma`

### 12. OpenRC `supervise-daemon` brackets embed uptime and respawn count (`[ started 00:04:27 (0) ]`)

- OS quirk / trap: standard OpenRC init scripts print `[  started  ]` in `rc-status -a`, but services managed by OpenRC's `supervise-daemon` append uptime and respawn count inside the status brackets (such as `[  started 00:04:27 (0) ]`). Exact string matching on the bracket contents misclassifies running supervised daemons as `down`.
- Observed live symptom: on `node-alpine` (Alpine Linux v3.24), both `koi` (`[  started 00:04:27 (0) ]`) and `sddm` (`[  started 00:04:27 (0) ]`) were reported as `status: down` in `s2 service.inventory` despite running normally.
- Adapter decision: extract the leading whitespace-delimited state token inside `[ ... ]` (`started`, `starting`, `stopping`, `crashed`/`failed`, `stopped`/`inactive`) in `parse_openrc_status`. Verified live on `node-alpine`: `koi`, `sddm`, `sshd`, and `ntpd` all report `up`.
- Capability handle: `openrc`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/services.rs`: `parse_openrc_status`
  - Unit test: `parses_alpine_324_openrc_supervise_daemon_status_rows`

### 13. Non-`systemd` (`dbus-run-session`) session bus lives at `/tmp/dbus-*` and `/proc/<pid>/environ`

- OS quirk / trap: on `systemd` distributions, `systemd --user` binds the session bus deterministically at `/run/user/<uid>/bus`. On non-`systemd` distros (Alpine OpenRC, Void `runit`, Gentoo OpenRC, Artix, Devuan), display managers launch `dbus-run-session`, creating a randomized socket like `/tmp/dbus-lV0kl07vpH` and exporting `DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/dbus-...,guid=...` only inside the desktop session's process tree.
- Observed live symptom: over bare SSH on `node-alpine` (Alpine 3.24 + KDE Plasma 6), `s2 get display.preview` failed because neither `/run/user/1000/bus` nor `DBUS_SESSION_BUS_ADDRESS` existed, preventing `spectacle` and `desktop/dbus_portal.rs` from connecting to KWin or `xdg-desktop-portal-kde`.
- Adapter decision: when `DBUS_SESSION_BUS_ADDRESS` is unset and `/run/user/<uid>/bus` is absent, scan same-UID live desktop processes (`plasmashell`, `kwin_wayland`, `gnome-shell`, `Hyprland`, `sway`, `dbus-run-session`) via `/proc/<pid>/environ` (`parse_proc_environ_desktop_vars` / `discover_desktop_proc_environ`), falling back to live current-UID `/tmp/dbus-*` Unix sockets (`find_tmp_dbus_socket`), and propagate the discovered `DBUS_SESSION_BUS_ADDRESS` into `display_child_env()` and `dbus_portal::resolve_dbus_session_socket_path()`. Verified live on `node-alpine` over bare SSH with no manual env vars.
- Capability handle: `linux_display_subadapters`, `linux_dbus_portal`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/desktop/mod.rs`: `DesktopProcEnv`, `parse_proc_environ_desktop_vars`, `discover_desktop_proc_environ`, `find_tmp_dbus_socket`, `display_child_env`
  - `crates/s2-adapter-linux/src/desktop/dbus_portal.rs`: `resolve_dbus_session_socket_path`
  - Unit test: `parse_proc_environ_desktop_vars_extracts_alpine_plasma6_dbus_run_session`

### 14. Zero-`ffmpeg` pure-Rust RFC-1951 PNG decoding and Alpine BusyBox `ntpd` clock telemetry

- OS quirk / trap: minimal Linux installations (like Alpine Linux v3.24) ship without `ffmpeg`, ImageMagick (`convert`), `timedatectl`, or `chronyc`. KDE `spectacle` writes dynamic-Huffman PNGs even when passed a `.ppm` filename, and Alpine runs BusyBox `ntpd` via OpenRC (`/run/openrc/started/ntpd`, `/etc/conf.d/ntpd` `NTPD_OPTS="-N -p pool.ntp.org"`).
- Observed live symptom: on `node-alpine` (Alpine 3.24, no `ffmpeg` or `convert`), `spectacle` captured the 1920x1080 screen into a PNG temp file, then `decode_image_file_with_probe` failed asking for `ffmpeg` or `convert`. Meanwhile `s2 clock` reported `ntp.synced: false` and an empty `ntp.server` even though OpenRC `ntpd` was running against `pool.ntp.org`.
- Adapter decision:
  1. Add a `#![forbid(unsafe_code)]`, zero-dependency RFC-1950/1951 PNG decoder (`s2_engine::decode_png_rgb24` supporting stored, fixed, and dynamic Huffman `BTYPE=2`, all 5 PNG scanline filters, and 8-bit Gray/RGB/Palette/GrayAlpha/RGBA with zip-bomb caps) and wire it as an in-process fast path in `s2_adapter_linux::media::decode_image_file_with_probe` (which also removes per-frame `ffmpeg` spawns on Bluefin GNOME portal PNGs).
  2. Add `/run/openrc/started/ntpd` plus `/etc/conf.d/ntpd` and `/etc/ntp.conf` parsers under `ClockBackend::PosixClock`. Verified live on `node-alpine`: bare-SSH `s2 get display.preview` (`62.0 KiB` PNG), 2-frame `mjpeg` (`124.3 KiB`), and `s2 clock` (`ntp.synced: true`, `ntp.server: pool.ntp.org`) all succeed without `ffmpeg`.
- Capability handle: `linux_media_pipeline`, `linux_display_subadapters`
- Code and test anchor:
  - [Portable PNG decoder](../../crates/s2-media/src/display/png.rs) (`decode_png_rgb24`)
  - `crates/s2-adapter-linux/src/media.rs`: `try_decode_png_in_process`, `decode_image_file_with_probe`
  - `crates/s2-adapter-linux/src/clock.rs`: `parse_alpine_confd_ntpd_server`, `parse_ntp_conf_server`, `read_host_ntp_status`
  - Unit tests: `decode_png_rgb24_decodes_real_libz_dynamic_huffman_rgba_png`, `decode_png_works_in_process_without_ffmpeg_or_convert`, `alpine_busybox_openrc_ntpd_parsers_and_posix_clock_status`

### 15. Linux `h264_nvenc` surface delay and dual-GPU VAAPI render node selection

- OS quirk / trap: two Linux GPU encoding behaviors compound on NVIDIA + Intel/AMD dual-GPU desktops:
  1. Even with `-preset p1 -tune ull`, FFmpeg's `h264_nvenc` holds 4 internal surfaces before emitting frame 0 unless `-zerolatency 1 -delay 0` is passed (which brings first-frame emission to frame #2).
  2. On dual-GPU systems where an NVIDIA discrete card sits at `/dev/dri/renderD128` (`vendor=0x10de`, no VAAPI H.264 encoder) and the Intel or AMD iGPU sits at `/dev/dri/renderD129` (`vendor=0x8086`/`0x1002`), hardcoding `-vaapi_device /dev/dri/renderD128` fails VAAPI with `No usable encoding entrypoint found`.
- Observed live symptom: on `node-cachyos` (CachyOS, RTX 3050 on `renderD128` + Intel HD 630 on `renderD129`), `s2 watch ./clip.mkv hw=on bitrate=4M as mp4` timed out on `h264_nvenc`'s 3-frame bootstrap and failed `h264_vaapi` against `renderD128`.
- Adapter decision: pass `-zerolatency 1 -delay 0` to `h264_nvenc`, expand bootstrap priming to up to 5 frames (exiting as soon as SPS/PPS arrive), and scan `/sys/class/drm/renderD*/device/vendor` (`select_vaapi_render_device_from_entries`) to pick a non-NVIDIA render node for VAAPI on dual-GPU hosts.
- Capability handle: `linux_media_pipeline` *(hardware GPU H.264 ladder)*
- Code and test anchor:
  - `crates/s2-adapter-linux/src/media.rs`: `build_ffmpeg_h264_args_for_backend`, `select_vaapi_render_device_from_entries`, `FfmpegH264Encoder::open_backend`

### 16. NixOS non-FHS layout (`/nix/store` bind mount, `/etc/zoneinfo`, no `/lib64/ld-linux`, default-deny firewall)

- OS quirk / trap: NixOS breaks four FHS Linux assumptions at once:
  1. There is no `/lib64/ld-linux-x86-64.so.2`, `/usr/bin`, or `/usr/share/zoneinfo`. Dynamically linked glibc binaries fail with `No such file or directory` unless wrapped with `nix-ld` or `patchelf`, binaries live under `/run/current-system/sw/bin` and `/nix/store/<hash>-*`, and `/etc/localtime` symlinks to `/etc/zoneinfo/<IANA>`.
  2. `/nix/store` is a read-only bind mount over the root block device (`/dev/sda2`), appearing as a second full-capacity row in `/proc/mounts`.
  3. `firewall.service` is enabled by default with a drop policy that blocks LAN TCP `7722` and UDP `5353` (mDNS) unless opened in `/etc/nixos/configuration.nix` (`networking.firewall.allowedTCPPorts = [ 7722 ]; networking.firewall.allowedUDPPorts = [ 5353 ];`).
- Observed live symptom: on `node-nixos` (NixOS 26.11 Zokor, Wyse 5070 Pentium J5005, headless), S²'s static `x86_64-unknown-linux-musl` binary ran without `nix-ld`, `patchelf`, or a `nixpkgs` wrapper, passed `s2 doctor` with `OK (0 anomalies)` across 114 entities, deduplicated `/` and `/nix/store` into one `root` volume (`64GB SATA Flash (ext4: 2 mounts)`), and resolved `system.clock` (`2.nixos.pool.ntp.org`, `America/New_York`) and `/nix/store/*` `binary_path` values. LAN probes to `:7722` and mDNS were dropped by `firewall.service` until opened.
- Adapter decision: avoid hardcoded `/usr/bin/*` paths across `s2-adapter-linux`, keep static `x86_64-unknown-linux-musl` as the canonical Linux fleet artifact, keep `split_once("zoneinfo/")` generic for both `/usr/share/zoneinfo/` and `/etc/zoneinfo/`, and rely on `deduplicate_mounts` to absorb `/nix/store`. Document the two-line `networking.firewall` declaration for NixOS fleet nodes.
- Capability handle: `procfs`, `procfs_storage_dedup`, `systemd`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/storage.rs`: `deduplicate_mounts`
  - `crates/s2-adapter-linux/src/clock.rs`: `parse_localtime_symlink`
  - Unit test: `parse_localtime_symlink` NixOS `/etc/zoneinfo/America/New_York` assertion in `clock.rs`

### 17. Pop!_OS 24.04 COSMIC (`cosmic-comp`, `wayland-1-renderD128` auxiliary socket, layered RON config, and `cosmic-screenshot`)

- OS quirk / trap: System76's Rust Wayland desktop (`cosmic-comp`) differs from GNOME, KDE, and generic `wlroots` in four ways:
  1. `cosmic-comp` creates an auxiliary DRM render-node socket `/run/user/<uid>/wayland-1-renderD128` next to the real display socket `wayland-1`; naive `wayland-*` prefix matching can pick the wrong socket.
  2. Display enumeration uses `cosmic-randr list` instead of `wlr-randr`, `kscreen-doctor`, or GNOME Mutter D-Bus `DisplayConfig`.
  3. Because Pop!_OS still ships `gsettings` for GTK apps, bare SSH sessions (`XDG_CURRENT_DESKTOP` unset) fall back to stale GNOME `gsettings` (`theme: light`, legacy wallpaper) instead of COSMIC's layered RON configuration (`~/.config/cosmic/<app>/v1/<key>` overriding `/usr/share/cosmic/<app>/v1/<key>`).
  4. Non-interactive screen capture works silently via `cosmic-screenshot --interactive=false --modal=false --notify=false --save-dir <tmp_dir>` (printing the saved PNG path to stdout), whereas an unprimed bare D-Bus portal call can time out.
- Observed live symptom: before `desktop/cosmic.rs`, `node-popos` (Pop!_OS 24.04 COSMIC, no `ffmpeg`) returned `0` rows on `s2 get system.display.inventory`, fell back to `linux/gnome-gsettings` (`light` theme instead of COSMIC `dark` + `#63d0df` cyan accent + Orion Nebula wallpaper), and timed out on `s2 get display.preview`.
- Adapter decision: add `#![forbid(unsafe_code)]` sub-adapter `crates/s2-adapter-linux/src/desktop/cosmic.rs` (`linux/cosmic-wayland`, `linux/cosmic-config`):
  1. Tighten `is_wayland_socket_name` in `desktop/mod.rs` to match `wayland-<digits>` strictly (skipping `wayland-1-renderD128`).
  2. Add passive `/proc/<pid>/comm` detection for `cosmic-comp` and `cosmic-session` ahead of `gsettings`.
  3. Parse `cosmic-randr list` for monitors, decode `cosmic-screenshot --interactive=false ...` in-process via `s2_engine::decode_png_rgb24` (no `ffmpeg` required, with `dbus_portal` fallback), and read/write layered RON for `CosmicTheme.Mode/v1/is_dark`, `CosmicTheme.{Dark|Light}/v1/{background,accent}`, and `CosmicBackground/v1/all`.
  4. Verified live on `node-popos` over bare SSH: `HDMI-A-2 (Gateway 2000 KX2153, 1920x1080@60 Hz)`, `theme: dark`, `#1b1b1b` / `#63d0df`, `85 KiB` 320x180 `display.preview` PNG, `170 KiB` 2-frame MJPEG stream, and LAN `HTTP 403 policy_denied` enforcement.
- Capability handle: `linux_display_subadapters` (`linux/cosmic-wayland`, `linux/cosmic-config`)
- Code and test anchor:
  - `crates/s2-adapter-linux/src/desktop/cosmic.rs`: `CosmicDesktopAdapter`, `parse_cosmic_randr_list`, `parse_cosmic_ron_base_rgb`, `parse_cosmic_background_ron`, `update_cosmic_background_ron`
  - `crates/s2-adapter-linux/src/desktop/mod.rs`: `is_wayland_socket_name`, `COSMIC_DESKTOP`, `DESKTOP_PROCESS_PRIORITY`
  - `crates/s2-adapter-linux/src/probe.rs`: `AppearanceBackend::CosmicConfig`, `infer_desktop_from_process_names`
  - Unit tests: `parse_cosmic_randr_list_parses_real_pop_os_single_multi_and_disabled_outputs`, `wayland_socket_discovery_skips_cosmic_renderd_auxiliary_socket`, `passive_cosmic_detection_takes_priority_over_gsettings`, `cosmic_ron_theme_and_background_parsers_cover_dark_light_accent_and_wallpapers`

### 18. Void Linux `runit`: `0700 root:root` supervise directories, `runsv` child tracing, and `sv check` dependencies

- OS quirk / trap: on Void Linux (`PID 1 = runit`), each enabled service is symlinked from `/var/service/<name> -> /etc/sv/<name>`, supervised by a `runsv <name>` process spawning both the service daemon and a companion logger (`vlogger`/`svlogd`). Because `/run/runit/supervise.<name>` is owned `0700 root:root`, `sv status /var/service/*` fails with `unable to open supervise/ok: access denied` for unprivileged callers.
- Observed live symptom: before `InitSystem::Runit`, Void Linux (`node-void`) fell into `init: unknown` with `0/0` services, while unprivileged `sv status /var/service/*` printed 13 `access denied` warnings.
- Adapter decision: add native `InitSystem::Runit` (`linux/procfs+sysfs+runit`, capability `runit`):
  1. Passively detect `runit` via `/run/runit`, `/var/service`, or `/etc/runit` when `systemd` and `OpenRC` markers are absent.
  2. Enumerate installed services from `/etc/sv/*` (directories containing `run`) and enabled autostart services from `/var/service/*`.
  3. Parse `/etc/sv/<name>/run` for the final `exec` binary (skipping `exec 2>&1`) and `sv check <dep>` / `sv start <dep>` dependency edges (such as `NetworkManager` and `lightdm` depending on `dbus`).
  4. Resolve live PID, `working_set_mb`, and `up`/`down` state through `/proc` (`resolve_runit_from_proc`: match `runsv <svc>` supervisors to their direct non-logger child, skipping `vlogger`/`svlogd`/`multilog`), use `sv status` when elevated, and plan `sv start|stop|restart <id>`, `ln -s /etc/sv/<id> /var/service/<id>`, and `rm -f /var/service/<id>` with transitive blast radius.
  5. Verified live on `node-void` (`void`): `13/33` services up with exact PIDs and RAM, `s2 service/dbus plan stop` reporting `blast_radius: 2 [NetworkManager, lightdm]`, `s2 doctor` = `OK (5/5 domains complete)`, and `s2 setup plan` emitting `/etc/sv/s2/run` and `xbps-install`.
- Capability handle: `runit`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/identity.rs`: `InitSystem::Runit`, `detect_from_paths`
  - `crates/s2-adapter-linux/src/services.rs`: `parse_runit_run_script`, `parse_runit_sv_status_output`, `resolve_runit_from_proc`, `runit_records_from_data`
  - `crates/s2-adapter-linux/src/setup.rs`: `build_daemon_item` (`"runit"`)
  - Unit tests: `parses_void_runit_run_scripts_binaries_and_dependencies`, `resolves_void_runit_services_from_proc_skipping_loggers_when_sv_status_denied`, `parses_root_runit_sv_status_output_and_plans_all_verbs_with_blast_radius`, `void_linux_runit_daemon_snippet_and_xbps_commands`

### 19. NVIDIA driver VRAM reservations and missing DRM usage counters must never imply 100% free

- OS quirk / trap: two Linux GPU telemetry sources over-report available VRAM if subtracted naively:
  1. Proprietary `nvidia-smi` reports `memory.total`, `memory.used`, and `memory.free` where `used + free < total` because the NVIDIA driver reserves several hundred MiB for firmware and page tables. Computing `available = total - used` invents ~400-600 MiB of phantom VRAM.
  2. Linux DRM drivers (such as Intel i915/xe or older amdgpu/nouveau setups) often expose `mem_info_vram_total` without `mem_info_vram_used`. Defaulting `used_bytes.unwrap_or(0)` turns an unmeasured GPU into a fabricated 100%-free pool.
- Observed live symptom: on `node-cachyos` (NVIDIA GeForce RTX 3050, `8192 MiB` total), `nvidia-smi` reported `7.6 GiB` free when idle due to ~400 MiB of driver reservation. Running `s2 fleet/all suitable inference vram=8GiB` with `memory.free` and `reserved_mb` preserved classified `node-cachyos` as `busy` (`7.6 GiB < 8.0 GiB`) instead of falsely recommending it and causing an OOM crash on model load.
- Adapter decision: tag every `MemoryPool` with `MemoryMeasurementKind` (`direct_free | computed_from_usage | os_budget | capacity_only`), `reported_free_mb`, `reserved_mb`, `measurement_source`, and `available_measured`. Keep `NvidiaGpuInfo.used_mb`/`free_mb` as `Option<u64>`, use `free_mb` directly when present (`direct_free` + `reserved_mb`), and enforce in `MemoryPool::from_measured` that `capacity_only` always zeroes `available_mb` and sets `available_measured = false`.
- Capability handle: `drm_vram`, `nvidia_vram`
- Code and test anchor:
  - `crates/s2-spec/src/context/compute/model.rs`: `MemoryMeasurementKind`, `MemoryEvidence`, `MemoryPool::from_measured`
  - `crates/s2-adapter-linux/src/memory.rs`: `parse_nvidia_smi_csv`, `memory_pools_from_nvidia_with_context`, `memory_pools_from_drm`

### 20. Universal Linux UTF-32 + VGA console buffers (`/dev/vcsa*` + `/dev/vcsu*`) and `root:tty` `0660` permissions

- OS quirk / trap: Linux kernels `>= 4.19` expose virtual consoles through `/dev/vcsa<N>` (4-byte header `[rows, cols, cursor_x, cursor_y]` plus 2-byte `(char, vga_attr)` cells) and `/dev/vcsu<N>` (4-byte little-endian UTF-32 Unicode code points), with the active VT at `/sys/class/tty/tty0/active`. Across distros these device nodes are `crw-rw---- root:tty`, so unprivileged users get `EACCES` until added to the `tty` group.
- Observed live symptom: live probing across all 6 Linux distros in the test flotilla (CachyOS, Bluefin, Alpine, NixOS, Pop!_OS, Void) confirmed both `/dev/vcsa*` and `/dev/vcsu*` were present with `crw-rw---- root:tty` permissions, while `tty0/active` varied by distro (`tty1`, `tty7` on Void LightDM, `tty8` on Alpine).
- Adapter decision: implement pure-Rust `crates/s2-adapter-linux/src/console.rs` zipping `/dev/vcsa*` (dimensions, cursor, 16-color VGA attributes) with `/dev/vcsu*` (UTF-32 Unicode characters), with 1-byte fallback. Default `system.console` to `TrustRing::Local` + `Secret`, list `system.console.inventory` metadata even when unreadable (`readable: false`), and emit a read-only `priv-tty-console` item in `s2 setup plan` (`usermod -aG tty`, Alpine `addgroup`, or NixOS `users.users.<user>.extraGroups = [ "tty" ];`).
- Capability handle: `linux/vcsa+vcsu` *(`system.console`)*
- Code and test anchor:
  - `crates/s2-spec/src/context/desktop/console.rs`: `ConsoleScreen`, `ConsoleVtRecord`, `format_vga_console_row`, `rasterize_console_rgb`
  - `crates/s2-adapter-linux/src/console.rs`, `crates/s2-adapter-linux/src/setup.rs`: `decode_vcsa_and_vcsu`, `probe_console_availability`, `priv-tty-console`

### 21. DRM connector DPMS sleep capture diagnostics and multi-distro daemon detach (`setsid` / BusyBox `killall`)

- OS quirk / trap: when a connected DRM output enters DPMS `Off`/`Standby`/`Suspend` (`/sys/class/drm/card*-*/dpms`) or a Wayland session locks (`loginctl LockedHint=yes`), Wayland compositors such as `cosmic-comp` halt frame presentation and screenshot tools time out with opaque errors. BusyBox on Alpine also lacks `pkill -x` (requiring `killall s2`), and SSH daemon launches without `setsid` and closed fds can hold remote SSH pipes open.
- Observed live symptom: on `node-popos` (Pop!_OS COSMIC), `HDMI-A-2` entering DPMS `Off` caused `cosmic-screenshot` to time out after 6s. During fleet rollout on `node-alpine`, `pkill -x s2` failed silently under BusyBox, leaving the previous daemon PID bound to port `7722`.
- Adapter decision: add pure-Rust `probe_drm_display_power` (`/sys/class/drm/card*-*/status` + `dpms`) and `diagnose_display_capture_failure` (with `loginctl LockedHint`) wired into `desktop/mod.rs`'s central capture dispatcher so sleeping or locked displays report the exact cause instead of generic timeouts. Use the native supervisor generated by `s2 install` for unattended service restarts.
- Capability handle: `linux_display_subadapters`, `system.display.virtual`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/desktop/mod.rs`: `probe_drm_display_power`, `diagnose_display_capture_failure`, `probe_virtual_display_runtimes`
  - Unit tests: `probe_drm_display_power_classifies_sleeping_awake_and_disconnected_outputs`, `probe_virtual_display_runtimes_follows_native_first_priority`

### 22. Ubuntu 24.04 `snapd.service` `SuccessExitStatus=42` and `Result=success` clean idle exit

- OS quirk / trap: on Ubuntu 24.04 Server (and any systemd unit declaring `SuccessExitStatus=`), `snapd.service` sets `SuccessExitStatus=42` and exits with status `42` when idle with zero snaps installed, waiting on `snapd.socket`. `systemctl show` reports `ExecMainStatus=42` alongside `Result=success`, `ActiveState=inactive`, and `SubState=dead`.
- Observed live symptom: on a clean Ubuntu 24.04.5 LTS install (`node-ubuntu`), `s2 doctor` flagged `snapd` as `[WARNING] [SERVICE_NOT_CRASHED] Autostart service snapd is down with non-zero exit_code=42`, turning a healthy host into `ATTENTION (1 anomaly)`.
- Adapter decision: include `Result` in `SYSTEMD_SHOW_PROPS` (no extra subprocesses) and treat non-zero `ExecMainStatus` as a clean exit (`exit_code = 0`) whenever `Result=success` and `ActiveState != "failed"`, while continuing to flag genuinely failed units (`Result=exit-code` / `signal` / `ActiveState=failed`). Clean Ubuntu 24.04.5 LTS now audits at `OK (0 anomalies)` across 211 entities.
- Capability handle: `systemd`
- Code and test anchor:
  - `crates/s2-adapter-linux/src/services.rs`: `SYSTEMD_SHOW_PROPS`, `SystemdShowProps::result`, `systemd_props_to_records`
  - Unit test: `ubuntu_snapd_success_exit_status_42_with_result_success_is_not_crashed`

### 23. Debian 13 labwc on a local seat with an elevated systemd service

**Monitor inventory.** For a root machine service without an explicit display environment, [the inventory adapter](../../crates/s2-adapter-linux/src/desktop/inventory.rs) shares the audio adapter's single-seat logind checks. It runs fixed, bounded helpers as the active local desktop user with an isolated environment. It checks the lock state and session before and after enumeration and rejects a changed display socket. X11 uses the display recorded by logind. Gamescope selects its Xwayland server through its runtime environment file, read as the desktop user. Both query RandR. On wlroots the adapter requires a single user-owned Wayland socket and queries `wlr-randr`. An explicit `S2_WLROOTS_USER` selection still takes precedence.

**Verification.** Compare `s2 display.inventory --json` in the active session with the service's loopback response and an authorized fleet query. Check the complete rows and a filtered query. A display socket by itself does not prove a monitor exists. No session credentials or screenshot permissions are needed for this metadata path. Capture and preview retain their independent access requirements.

**Explicit wlroots capture configuration**

- **OS quirk** — labwc can run on a local Wayland seat without a display manager. The desktop user owns the Wayland socket. A system service running as root normally discovers only its own session.
- **Observed symptom** — On labwc 0.8.3 with `wlr-randr` 0.4.1 the desktop account reported one 800×480 output at 60 Hz. The same query from the system service returned zero rows. Installing `grim` supplied the missing capture helper.
- **Adapter decision** — For a single local seat, a root service can opt in with `Environment=S2_WLROOTS_USER=<uid>:<gid>` in a systemd service override. Substitute the desktop account's numeric IDs. Leave this unset for normal same-user discovery. The adapter requires one user-owned Wayland socket in a private runtime directory and checks the active seat with logind. It runs only the display helpers and session checks under that account, with an isolated environment. The session must report active, local, Wayland and unlocked. Check the privacy of the serving route before enabling this feature. The setting does not authenticate remote viewers or change the trust policy.
- **Capabilities** — `linux/wlroots-seat` provides `system.display.inventory`, `system.display.preview` and `system.display.capture` through `/usr/bin/loginctl`, `/usr/bin/wlr-randr` and `/usr/bin/grim`. Clipboard, audio and appearance keep the caller's session.
- **Code and tests** — [wlroots_seat.rs](../../crates/s2-adapter-linux/src/desktop/wlroots_seat.rs) contains `labwc_requires_explicit_non_root_account_and_active_local_seat` and `labwc_output_selects_the_connected_panel_for_grim`. Live validation returned one monitor, a 320×192 PNG preview and two bounded multipart frames.

### 24. Wayland preview on a low-power Debian system

On a small labwc desktop, launching two `loginctl` processes per frame took around 50 ms by itself. A 30 Hz request allows 33.3 ms for a frame. Resolve the output once per stream, keep the system D-Bus connection open and repeat the actual authorization checks. The [login1 reader](../../crates/s2-adapter-linux/src/desktop/dbus_portal/logind.rs) checks the user, seat, type, class, active state, remote state and lock hint. Loss of the fast path falls back to the existing checked one-shot path.

For high-rate previews the adapter can overlap two bounded capture requests, resize and encode. A late consumer slows the producers. Identical RGB frames reuse the previous encoded payload. A requested rate is a target. Never require a machine to meet it before exposing preview.

**Optional JPEG acceleration.** On Debian 13, `libjpeg-turbo-progs` supplies `cjpeg` and pulls in `libturbojpeg0`. The runtime library alone does not provide the command. This also works when the packaged `grim` has JPEG disabled because S² reads PPM and encodes it separately. Check `cjpeg -version` and the reported frame encoder. Restart an already running S² instance if it cached an earlier encoder probe.

Choose **Lossy** in Live or run `s2 watch display.capture width=640 compression=lossy every 30hz take 60 as mjpeg` with a binary consumer. Look for `linux/libjpeg-turbo` and `image/jpeg`. Multipart framing supports both JPEG and PNG. Auto defaults to lossless PNG and a missing JPEG helper does not block capture. Set `S2_DISPLAY_TIMING=1` on a short diagnostic run to print per-stage microseconds and encoded sizes to stderr.

**Optional installation.** [Package suggestions](../HOWTO.md#optional-package-suggestions) map missing helpers to the host's package manager. The operator selects features and can preview the native command. Linux discards cached helper probes after a live package action so the next capture can pick up a new encoder. The setup summary is advisory and does not affect health or readiness.

## Battery evidence on Linux

Prefer system batteries in the power supply class and respect explicit presence reports. Ignore peripheral batteries. Count ACPI PNP0C0A definitions separately from bindings to the battery driver. Inspect only directory names and driver symlinks. Reading ACPI status can evaluate firmware methods and issue controller writes. Multiple unbound definitions can exist on a machine with no usable battery interface.

When one definition and one binding leave occupancy unknown, an explicit detailed presence or battery read can consult a bounded current-boot kernel journal. Only a recognized single-slot observation qualifies as historical evidence. Leave the current answer null. Missing journal access is normal. Early boot wall clocks can predate time synchronization. Never use the event timestamp to infer uninterrupted presence, discharge time or reserve.

### Minimal Linux desktops and services

- Probe `loginctl` and the login1 system bus independently of PID 1. Both OpenRC and runit desktops can use elogind. `busctl` returns typed inhibitor records on these systems. Keep application-provided reasons private.
- Read the zone name from `/etc/localtime` when it links into `zoneinfo`. A running OpenRC `ntpd` can coexist with the kernel's `STA_UNSYNC` flag. Check `adjtimex` before reporting sync. `s2 clock plan sync` previews the available action.
- `ip -4 addr show` exposes broadcast addresses on BusyBox. For suspend, inspect `/sys/power/state` and available providers. Use `s2 power plan suspend` to inspect the chosen backend without suspending the host.
- Audio and clipboard commands inherit session variables through the shared command runner. The event hub starts `pactl subscribe` on demand, retries failed connections with bounded backoff, and stops the reader on last disconnect.

### Linux virtual memory commitment

Read `/proc/sys/vm/overcommit_memory` alongside `CommitLimit` and `Committed_AS`. Only strict mode 2 supports treating the difference as a budget. In heuristic or permissive mode, or if policy cannot be read, `commit-system` reports `accounting_only`. Its observed `used_mb` can exceed the reference `total_mb`. Check `available_measured` before interpreting headroom or pressure. Missing commit counters do not justify a RAM-plus-swap estimate. The physical DRAM check remains independent. [Linux overcommit accounting](https://docs.kernel.org/mm/overcommit-accounting.html).

Compare `s2 memory.inventory where medium=commit` with those kernel values and `s2 doctor`. The synthetic test `commit_accounting_is_not_allocatable_headroom` also checks strict mode and concurrent DRAM pressure.
