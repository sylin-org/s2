# Linux Adapter Lessons Learned & Capability Decisions (`s2-adapter-linux`)

**Adapter ID:** `linux/procfs+sysfs+<systemd|openrc>`  
**Verified Silicon Targets:**
- `test-01` — CachyOS desktop, `systemd`, Btrfs 7-subvolume root (`/dev/sda2`), NVIDIA GeForce RTX 3050 (8 GiB), GLIBC 2.44
- `stone-obsidian-summit` — Debian 13 server, Intel Core i5-13500, `systemd`, LVM `dm-0` over NVMe (`CT500P5PSSD8`), root-owned MongoDB on `tcp/27017`, GLIBC 2.41
- `stone-topaz-butte` — Dell Wyse 5070 thin client, Intel Pentium Silver J5005, LVM `dm-0` over 64 GB SATA flash, headless low-power Stone

**Execution Principle:** `#![forbid(unsafe_code)]` pure Rust parsing over `/proc` and `/sys` with zero-subprocess cold paths, gated external probes only when hardware vendor IDs require them, and static `x86_64-unknown-linux-musl` fleet distribution.

---

## Capability Handle Map

Declared cold (zero hardware probing) in `crates/s2-adapter-linux/src/identity.rs`:

| Capability Handle | Advertising Status | Subsystem / Scope |
| :--- | :--- | :--- |
| `procfs` | Advertised (`identity.rs`) | `/proc/meminfo`, `/proc/mounts`, `/proc/stat`, `/proc/<pid>/*` zero-`unsafe` collectors (`host.rs`, `memory.rs`, `storage.rs`, `processes.rs`) |
| `sysfs_pci_usb` | Advertised (`identity.rs`) | `/sys/bus/pci`, `/sys/bus/usb`, `/sys/block`, PCIe/USB link bottleneck synthesis (`devices.rs`) |
| `drm_vram` | Advertised (`identity.rs`) | `/sys/class/drm/card*/device/mem_info_vram_*` (AMD `amdgpu`) and `lmem_*` (Intel `i915`/`xe`) VRAM/GTT telemetry (`memory.rs`) |
| `systemd` / `openrc` | Advertised (`identity.rs`, passive path-detected) | Dual init-system symmetry for services, dependency graphs, dry-run plans, and post-condition convergence (`services.rs`) |
| `proc_net_sockets` | Advertised (`identity.rs`) | `/proc/net/{tcp,tcp6,udp,udp6}` little-endian hex decoding, IPv4-mapped IPv6 normalization, inode-to-PID correlation (`sockets.rs`) |
| `procfs_storage_dedup` | Ledger handle (refined facet of `procfs`) | Canonical block-source mount deduplication for Btrfs subvolumes & bind mounts (`storage.rs`) |
| `sysfs_dm_slaves` | Ledger handle (refined facet of `sysfs_pci_usb`) | Recursive `/sys/block/dm-*/slaves/` and `md*/slaves/` physical bus & model resolution (`storage.rs`, `devices.rs`) |
| `nvidia_vram` | Ledger handle (companion to `drm_vram`) | PCI `0x10de`-gated `nvidia-smi` VRAM probe + companion `.1` GPU HDMI audio suppression (`memory.rs`, `devices.rs`) |

---

## Recorded Lessons

### 1. Btrfs Multi-Subvolume Mounts Inflating Storage 7x

- **OS Quirk / Trap:** Modern Linux distributions using Btrfs (such as CachyOS, Arch, and Fedora) mount multiple subvolumes (`/@`, `/@home`, `/@root`, `/@srv`, `/@cache`, `/@log`, `/@tmp`) as separate rows in `/proc/mounts` all backed by the same partition (`/dev/sda2`). Both `df -Pk` and `statvfs` report the entire backing partition capacity on every single subvolume mount point.
- **Observed Live Symptom:** On `test-01` (7 Btrfs subvolumes on a single `484 GB` `/dev/sda2` SSD), summing parsed `/proc/mounts` rows inflated total host storage **7x from `484 GB` → `3.24 TB`** and cluttered `s2 this storage` with seven identical capacity rows.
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
- **Observed Live Symptom:** Running `s2 this sockets` as an unprivileged user on `stone-obsidian-summit` accurately detected MongoDB listening on wildcard `0.0.0.0:27017` (triggering `SENSITIVE_PORT_EXPOSURE` in `s2 this doctor`), but could not inspect `/proc/<mongod-pid>/fd/*`. Representing unresolved ownership as `pid: 0` misleads operators and LLMs into confusing an inaccessible root daemon with kernel `PID 0`.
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
