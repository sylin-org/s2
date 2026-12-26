# S² per-OS adapter lessons ledger

Operating systems often omit fields, double-count virtualized views, hide physical buses behind software mappers, and enforce silent privilege boundaries. When S² runs into an OS-specific quirk on real hardware, the fix lives once inside the compile-time adapter (`s2-adapter-*`) and is recorded here.

To validate or extend S² on another OS, distro, or compositor with a coding agent, see [`ADAPTER_PLAYBOOK.md`](./ADAPTER_PLAYBOOK.md) and [`CONTRIBUTING.md`](../../CONTRIBUTING.md) for copy-paste prompts, a read-only audit checklist, the sub-adapter wiring map, and PR templates.

## The adapter lessons contract

Every entry in this ledger follows four rules:

1. Record it once on real hardware. Document the OS quirk or trap, the observed symptom with concrete hardware and OS numbers, and the adapter decision used to produce truthful Stage-1 atoms.
2. Bind it to an S² capability handle. Each adapter behavior or hardware-specific path maps to an explicit capability handle exposed cold (without hardware I/O) through `AdapterInfo.capabilities`, `s2 describe`, and the host's Machine Card (`s2 card` and mDNS `_s2._tcp.local.` TXT). Humans, LLMs, and Gear-2 LAN query planners do not have to guess whether an adapter supports DXGI VRAM, LVM slave traversal, `systemd`, `OpenRC`, `runit`, or FreeBSD `rc.d`.
3. Lock it in with a regression anchor. Every lesson links to its implementing file and symbol plus a unit or live conformance test (`cargo test -p s2-adapter-*`) so later refactors do not re-introduce the bug.
4. Report boundaries honestly. When caller privileges or kernel rules block visibility (such as unprivileged `/proc/<root-pid>/fd/*` reads on Linux or protected SCM DACLs on Windows), the adapter computes the answer from an authorized kernel view (`NtQuerySystemInformation`, reverse-BFS over `lpDependencies`) or reports an explicit boundary (`pid: null` or `unprivileged`) instead of emitting fake zeros.

## Per-OS adapter matrix

| OS adapter | Ledger | Status | Verified live hardware and OS targets | `adapter_id` | Advertised (`identity.rs`) and tracked capability handles | Recorded lessons |
| :--- | :--- | :--- | :--- | :--- | :--- | :---: |
| Windows (`W`) | [`windows.md`](./windows.md) | Live-proven | `workstation-01`: Windows 11 Pro 26H2, AMD Radeon RX 7900 XTX (24 GiB), DisplayLink USB Indirect Display, Realtek 2.5GbE | `windows/win32+dxgi+scm` | Advertised (`identity.rs`): `dxgi_vram`, `pdh_gpu_memory`, `win32_scm`, `win32_scm_notify`, `setupapi_cfgmgr32`, `iphelper_sockets`, `nt_process_info`, `ntfs_vss`<br>Tracked granular/namespace handles: `win32_host`, `shell_native_linq`, `dxgi_capture_60hz`, `win32_media_foundation`, `win32_push_events`, `koi_verified_https`, `windows/wddm-idd`, `windows/win32-computer-name` | 14 |
| Linux (`L`) | [`linux.md`](./linux.md) | Live-proven | `node-cachyos` (CachyOS, KDE Plasma 6, Btrfs 7-subvol, RTX 3050 NVENC, GLIBC 2.44)<br>`node-bluefin` (Bluefin 44 Immutable `composefs`, GNOME Wayland, PipeWire)<br>`node-alpine` (Alpine 3.24, OpenRC `supervise-daemon`, KDE Plasma 6, `musl`)<br>`node-nixos` (NixOS 26.11 Zokor, non-FHS `/nix/store`, `systemd 262.2`, static `musl`)<br>`node-popos` (Pop!_OS 24.04 LTS, System76 COSMIC Wayland `cosmic-comp`, PipeWire, no `ffmpeg`)<br>`node-ubuntu` (Ubuntu 24.04.5 LTS Server, `systemd` `snapd` `Result=success`, `apt`, headless, static `musl`)<br>`node-void` (Void Linux, `runit` `runsv` `/proc` tracing, Xfce/X11, `chronyd`, `ffmpeg`)<br>`node-debian-srv` (Debian 13, Core i5-13500, LVM `dm-0` NVMe, GLIBC 2.41)<br>`node-debian-tc` (Wyse 5070, Pentium J5005, Debian 13 headless)<br>Debian 13 with labwc 0.8.3 on Wayland (systemd service, wlroots) | `linux/procfs+sysfs+<systemd\|openrc\|runit>` | Advertised (`identity.rs`): `procfs`, `procfs_storage_dedup`, `sysfs_pci_usb`, `sysfs_dm_slaves`, `drm_vram`, `nvidia_vram` (conditional on PCI `0x10de`), `systemd` / `openrc` / `runit`, `proc_net_sockets`<br>Tracked granular/namespace handles: `linux_display_subadapters`, `linux/wlroots-seat`, `linux_dbus_portal`, `linux_media_pipeline`, `linux_push_events`, `linux/vcsa+vcsu`, `system.display.virtual`, `linux/hostnamectl` | 23 |
| FreeBSD (`F`) | [`freebsd.md`](./freebsd.md) | Live-proven | `node-freebsd`: FreeBSD 15.2-RELEASE (`amd64`), Wyse 5070, Pentium J5005, ZFS `zroot` (12 datasets, ARC), Intel UHD 605, Realtek ALC225 OSS, `rc.d`, Koi mesh | `freebsd/sysctl+zfs+rcd` | Advertised (`identity.rs`): `sysctl`, `zfs_arc`, `zfs_pool_dedup`, `geom_disks`, `pciconf_topology`, `rc_d`, `sockstat_sockets`, `oss_mixer`<br>Namespace backends: `freebsd/hostname+sysrc`, `freebsd/pkg` | 9 |
| macOS (`M`) | *(reserved slot)* | Planned | Apple Silicon (Unified Memory / IOKit / `launchd`) | `macos/iokit+launchd` *(planned)* | `iokit_topology`, `unified_memory`, `launchd`, `bsd_sockets` *(planned)* | 0 |

## Current coverage and open contribution gaps

Use this table to see what works today versus where new sub-adapters or OS ports are welcome:

| Area | Shipped today | Open contribution gaps |
| :--- | :--- | :--- |
| Windows (`s2-adapter-windows`) | Core telemetry, DXGI+PDH VRAM, Win32 SCM + notify, SetupAPI/CfgMgr32, DXGI 60 Hz capture, WIC, WASAPI + FFT, Media Foundation H.264/AAC, COM push events, packages/`winget`, operator power/name | Multi-GPU heterogeneous capture testing; Windows ARM64 validation |
| Linux init systems | `systemd`, `OpenRC` (including `supervise-daemon`), `runit` (`/proc` tracing) | `s6` / `dinit` / SysVinit sub-adapters |
| Linux storage and filesystems | ext4, xfs, Btrfs multi-subvolume dedup, LVM/LUKS `dm-*`/`md*` slave traversal, `composefs`/`ostree` | ZFS-on-Linux multi-dataset pool dedup (currently implemented on FreeBSD, not yet ported to Linux `storage.rs`) |
| Linux Wayland / X11 desktops | GNOME (pure-Rust D-Bus portal + `gsettings`), KDE Plasma 6 (`kscreen-doctor`/`spectacle`), COSMIC (`cosmic-randr`/`cosmic-screenshot`/RON), Hyprland (`hyprctl`/`grim`), generic `wlroots`/Sway (`wlr-randr`/`grim`), X11 (`xrandr`/`ffmpeg`), headless TTY + `/dev/vcsa*`+`/dev/vcsu*` | Niri (`niri msg`), Sway-native `swaymsg` IPC and appearance, Cinnamon/Xfce/MATE appearance sub-adapters, GNOME `ScreenCast` + PipeWire 60 Hz continuous streaming |
| Linux audio | PipeWire and PulseAudio (`pactl`/`parec`/`wpctl`), `pactl subscribe` push events | ALSA-only headless/embedded audio backend |
| FreeBSD (`s2-adapter-freebsd`) | Core telemetry, ZFS ARC + multi-dataset pool dedup, `geom`, `pciconf`+`ifconfig`, `rc.d` + `daemon(8)`, `sockstat`, native OSS `/dev/sndstat`+`mixer`, `pkg`/`freebsd-update`, operator power/name, `s2 setup` | FreeBSD Xorg/Wayland desktop display, capture, clipboard, media encoding, and push event monitor |
| macOS (`s2-adapter-macos`) | Planned slot only (CLI exits with an explicit unsupported-OS error unless `S2_ALLOW_FIXTURE=1`) | Full `crates/s2-adapter-macos` crate (IOKit, Unified Memory, `launchd`, CoreAudio, ScreenCaptureKit, BSD sockets) |

## Standard entry format

Each per-OS ledger file uses five fields per lesson so entries stay consistent and link straight to code:

- OS quirk / trap: the kernel, driver, registry, sysfs, or shell behavior that misleads naive callers.
- Observed live symptom: exact failure or false metric reproduced on named hardware.
- Adapter decision: normalization, fallback, or grammar rule implemented in S².
- Capability handle: the handle advertised on `AdapterInfo` and the host's `MachineCard`.
- Code and test anchor: crate file paths, function or struct symbols, and unit or live test names.
