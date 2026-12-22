# S² Per-OS Adapter Lessons Ledger

Real operating systems do not fail cleanly—they lie by omission, double-count virtualized views, hide physical buses behind software mappers, and enforce silent privilege boundaries. Every time S² encounters an OS-specific quirk on physical silicon, that finding is absorbed **once** at the compile-time Adapter Seam (`s2-adapter-*`) and permanently recorded in this ledger.

> **Want to validate or extend S² on your own OS, distro, or compositor with a coding agent?** Point your agent at **[`ADAPTER_PLAYBOOK.md`](./ADAPTER_PLAYBOOK.md)** (and root [`AGENTS.md`](../../AGENTS.md)) for copy-paste prompts, a read-only audit checklist, sub-adapter wiring map, and PR template.

---

## The Adapter Lessons Contract

Every OS lesson in this ledger obeys a four-part engineering contract:

1. **Record Once on Real Silicon:** Document the exact **OS Quirk / Trap**, the **Observed Live Symptom** (with concrete hardware/OS metrics), and the **Adapter Decision** chosen to produce truthful Stage-1 atoms.
2. **Bind to an S² Capability Handle:** Every adapter behavior or hardware-specific strategy maps to an explicit capability handle surfaced cold (zero hardware I/O) via `AdapterInfo.capabilities`, `s2 describe`, and the host's **Machine Card** (`s2 card` / mDNS `_s2._tcp.local.` TXT). Consumers—humans, LLMs, and Gear-2 LAN query planners—never guess whether an adapter supports DXGI VRAM, LVM slave traversal, `systemd`, or `OpenRC`.
3. **Lock In With a Regression Anchor:** Every lesson points directly to its implementing file/symbol and a unit or live conformance test (`cargo test -p s2-adapter-*`) so future refactors cannot silently re-introduce OS lies.
4. **Fail Honest, Never Fabricate:** When caller privileges or kernel boundaries block visibility (for example, unprivileged `/proc/<root-pid>/fd/*` reads on Linux or protected SCM DACLs on Windows), the adapter either computes the truth from an authorized kernel view (`NtQuerySystemInformation`, reverse-BFS over `lpDependencies`) or reports an explicit boundary (`pid: null` / `unprivileged`) rather than emitting fabricated zeros.

---

## Per-OS Adapter Matrix

| OS Adapter | Ledger | Status | Verified Live Hardware & OS Targets | `adapter_id` | Advertised & Tracked Capability Handles | Recorded Lessons |
| :--- | :--- | :--- | :--- | :--- | :--- | :---: |
| **Windows (`W`)** | [`windows.md`](./windows.md) | **Live-Proven** | `leo-desktop-01` — Windows 11 Pro 26H2, AMD Radeon RX 7900 XTX (24 GiB), DisplayLink USB Indirect Display, Realtek 2.5GbE | `windows/win32+dxgi+scm` | **Advertised (`identity.rs`):** `dxgi_vram`, `win32_scm`, `win32_scm_notify`, `setupapi_cfgmgr32`, `iphelper_sockets`, `ntfs_vss`<br>**Tracked Granular Handles:** `nt_process_info`, `win32_host`, `shell_native_linq`, `dxgi_capture_60hz`, `win32_media_foundation`, `win32_push_events`, `koi_verified_https`, `windows/wddm-idd`, `windows/win32-computer-name` | 12 |
| **Linux (`L`)** | [`linux.md`](./linux.md) | **Live-Proven** | `test-cachyos` (CachyOS, KDE Plasma 6, Btrfs 7-subvol, RTX 3050 NVENC, GLIBC 2.44)<br>`test-bluefin` (Bluefin 44 Immutable `composefs`, GNOME Wayland, PipeWire)<br>`test-03` (Alpine 3.24, OpenRC `supervise-daemon`, KDE Plasma 6, `musl`)<br>`test-nixos` (NixOS 26.11 Zokor, non-FHS `/nix/store`, `systemd 262.2`, static `musl`)<br>`test-popos` (Pop!_OS 24.04 LTS, System76 COSMIC Wayland `cosmic-comp`, PipeWire, zero `ffmpeg`)<br>`test-ubuntu` (Ubuntu 24.04.5 LTS Server, `systemd` `snapd` `Result=success`, `apt`, headless, static `musl`)<br>`void` (Void Linux, `runit` `runsv` `/proc` tracing, Xfce/X11, `chronyd`, `ffmpeg`)<br>`stone-obsidian-summit` (Debian 13, Core i5-13500, LVM `dm-0` NVMe, GLIBC 2.41)<br>`stone-topaz-butte` (Wyse 5070, Pentium J5005, Debian 13 headless) | `linux/procfs+sysfs+<systemd\|openrc\|runit>` | **Advertised (`identity.rs`):** `procfs`, `sysfs_pci_usb`, `drm_vram`, `systemd` / `openrc` / `runit`, `proc_net_sockets`<br>**Tracked Granular Handles:** `procfs_storage_dedup`, `sysfs_dm_slaves`, `nvidia_vram`, `linux_display_subadapters`, `linux_dbus_portal`, `linux_media_pipeline`, `linux_push_events`, `linux/vcsa+vcsu`, `system.display.virtual`, `linux/hostnamectl` | 22 |
| **FreeBSD (`F`)** | [`freebsd.md`](./freebsd.md) | **Live-Proven** | `test-freebsd` — FreeBSD 15.2-RELEASE (`amd64`), Wyse 5070, Pentium J5005, ZFS `zroot` (12 datasets, ARC), Intel UHD 605, Realtek ALC225 OSS, `rc.d`, Koi mesh | `freebsd/sysctl+zfs+rcd` | **Advertised (`identity.rs`):** `sysctl`, `zfs_arc`, `zfs_pool_dedup`, `geom_disks`, `pciconf_topology`, `rc_d`, `sockstat_sockets`, `oss_mixer`, `freebsd/hostname+sysrc` | 9 |
| **macOS (`M`)** | *(reserved slot)* | **Planned** | Apple Silicon (Unified Memory / IOKit / `launchd`) | `macos/iokit+launchd` *(planned)* | `iokit_topology`, `unified_memory`, `launchd`, `bsd_sockets` *(planned)* | 0 |

---

## Standard Entry Format

All per-OS ledger files use the same five-field structure per lesson so lessons stay scannable, auditable, and directly linked to code:

- **OS Quirk / Trap:** The kernel, driver, registry, sysfs, or shell mechanic that misleads naive callers.
- **Observed Live Symptom:** Exact failure or false metric reproduced on named physical hardware.
- **Adapter Decision:** Deterministic normalization, fallback, or grammar rule implemented in S².
- **Capability Handle:** The S² capability handle advertised on `AdapterInfo` / the host's `MachineCard`.
- **Code & Test Anchor:** Exact crate file paths, function/struct symbols, and verified unit or live test names.
