# FreeBSD Adapter Lessons Learned & Capability Decisions (`s2-adapter-freebsd`)

**Adapter ID:** `freebsd/sysctl+zfs+rcd`  
**Verified Silicon Targets:**
- `test-freebsd` — FreeBSD 15.2-RELEASE (`amd64`), Dell Wyse 5070 thin client, Intel Pentium Silver J5005 (4c/4t), 8 GiB DRAM, 64 GB SATA Flash (`ada0`, ZFS `zroot` with 12 datasets + `/boot/efi`), Intel UHD Graphics 605 (`vgapci0`), Realtek GbE (`re0`, `1000baseT <full-duplex>`), Intel CNVi WiFi (`iwm0`), Realtek ALC225 OSS audio (`pcm0`, `pcm1`, `pcm2`), `rc.d` init, `koi` local mesh (`https://s2.test-freebsd.internal`), `lightdm` + `Xorg`

**Execution Principle:** `#![forbid(unsafe_code)]`, zero third-party dependencies, cross-platform compilable and unit-testable on Windows, Linux, and FreeBSD (`cargo test --workspace`), driven by batched `sysctl`, `zpool`, `geom`, `pciconf`, `ifconfig`, `service`/`rc.d`, `sockstat`, `/dev/sndstat`, and `mixer` with strict bounded subprocess timeouts.

---

## Capability Handle Map

Declared cold (zero hardware probing) in `crates/s2-adapter-freebsd/src/identity.rs`:

| Capability Handle | Advertising Status | Subsystem / Scope |
| :--- | :--- | :--- |
| `sysctl` | Advertised (`identity.rs`) | Batched `sysctl` host identity, CPU `kern.cp_time` delta, uptime, load average, and VM page counters (`host.rs`, `memory.rs`) |
| `zfs_arc` | Advertised (`identity.rs`) | Reclaimable ZFS ARC (`kstat.zfs.misc.arcstats.size - arcstats.c_min`) subtracted from `vm.stats.vm.v_wire_count` so ZFS cache never triggers false DRAM pressure (`memory.rs`) |
| `zfs_pool_dedup` | Advertised (`identity.rs`) | Collapses multi-dataset ZFS pools (`zroot/ROOT/default`, `zroot/home`, `zroot/usr/src`, ...) into one `StorageVolume` per pool using exact `zpool list -Hp` capacity and `vss_capable: true` (`storage.rs`) |
| `geom_disks` | Advertised (`identity.rs`) | Physical disk bus inference (`nvme`/`sata`/`usb`/`virtual_bus`) and hardware drive model enrichment via `geom disk list` (`storage.rs`, `devices.rs`) |
| `pciconf_topology` | Advertised (`identity.rs`) | PCI device inventory via `pciconf -lv` joined with `ifconfig -a` NIC link speed/duplex/status and `geom` disk exports (`devices.rs`) |
| `rc_d` | Advertised (`identity.rs`) | Native `rc.d` service catalog (`service -e`/`-l`), `# PROVIDE:`/`# REQUIRE:` dependency graph, transitive blast radius, dry-run plans, `0600` PID-file `ps` fallback, and `daemon(8)` supervisor child aggregation (`services.rs`) |
| `sockstat_sockets` | Advertised (`identity.rs`) | Live listening and connected TCP/UDP socket table via `sockstat -46l`/`-46c` with real PIDs & command names even for unprivileged callers (`sockets.rs`) |
| `oss_mixer` | Advertised (`identity.rs`) | Native FreeBSD OSS audio via `/dev/sndstat`, `mixer -f /dev/mixer<N>`, and `sysctl hw.snd.default_unit` (omitted honestly when zero `pcm*` endpoints exist) (`namespaces.rs`) |

---

## Recorded Lessons

### 1. ZFS ARC Inflates `vm.stats.vm.v_wire_count` Into False DRAM Pressure

- **OS Quirk / Trap:** On ZFS-on-root FreeBSD systems, the ZFS Adaptive Replacement Cache (ARC) is accounted inside wired kernel memory (`vm.stats.vm.v_wire_count`). A naive `used = active + wire` calculation counts gigabytes of immediately reclaimable ZFS read cache as hard application memory usage.
- **Observed Live Symptom:** On `test-freebsd` (8 GiB DRAM, ZFS `zroot`), `kstat.zfs.misc.arcstats.size` routinely grew above `2.0 GiB` during compilation and file reads, inflating naive wired memory usage and threatening false `memory.dram` pressure alerts even while `~5.8 GiB` of DRAM was freely reclaimable.
- **Adapter Decision:** Query VM counters and `kstat.zfs.misc.arcstats.{size,c_min}` in a single batched `sysctl -i` call (`-i` tolerates UFS-only hosts without ZFS OIDs cleanly). Compute `reclaimable_arc = arc_size.saturating_sub(arc_c_min)`, subtract `reclaimable_arc` from `wired_bytes`, and report exact `used_mb + available_mb == total_mb`.
- **Capability Handle:** `zfs_arc`
- **Code & Test Anchor:**
  - `crates/s2-adapter-freebsd/src/memory.rs`: `parse_memory_sysctl`, `memory_pools_from_sysctl`, `read_memory_pools`
  - Unit tests: `zfs_arc_reclaimable_accounting_prevents_false_memory_pressure`, `ufs_only_host_without_zfs_arc_oids_computes_cleanly`

---

### 2. Multi-Dataset ZFS Pools Inflate Storage Capacity 10x–12x in `df -kT`

- **OS Quirk / Trap:** Default FreeBSD ZFS-on-root installations create ~12 datasets sharing a single physical zpool (`zroot/ROOT/default`, `zroot/home`, `zroot/tmp`, `zroot/usr/ports`, `zroot/usr/src`, `zroot/var/audit`, `zroot/var/crash`, `zroot/var/log`, `zroot/var/mail`, `zroot/var/tmp`, etc.). Every dataset row in `df -kT` reports the full pool size.
- **Observed Live Symptom:** On `test-freebsd` (single 64 GB SATA flash `ada0` backing `zroot`), summing `df -kT` rows without deduplication would multiply reported storage **12x (`58 GiB` → `~700 GiB`)** and clutter `s2 storage` with a dozen duplicate rows.
- **Adapter Decision:** Group all `zfs` rows by pool name (`dataset.split('/').next()`), collapse each pool into one `StorageVolume` anchored at `/` (or shortest mount path), source authoritative pool size/free bytes from `zpool list -Hp -o name,size,alloc,free`, enrich the label with the physical GEOM disk model plus `(zfs: N datasets)`, and set `vss_capable = true` for native ZFS snapshots. Skip pseudo-filesystems (`devfs`, `fdescfs`, `procfs`, `tmpfs`, `linprocfs`, `linsysfs`, `nullfs`).
- **Capability Handle:** `zfs_pool_dedup`
- **Code & Test Anchor:**
  - `crates/s2-adapter-freebsd/src/storage.rs`: `parse_df_kt`, `parse_zpool_list_hp`, `parse_geom_disk_list`, `build_storage_volumes`
  - Unit test: `deduplicates_12_zfs_datasets_into_single_pool_with_vss_and_geom_label`

---

### 3. Base `rc.d` Daemons (`cron`, `syslogd`, `devd`) Use `0600 root:wheel` PID Files

- **OS Quirk / Trap:** Several core FreeBSD base daemons write their `/var/run/*.pid` files with mode `0600 root:wheel` (`/var/run/cron.pid`, `/var/run/syslog.pid`, `/var/run/devd.pid`). When an unprivileged user runs `service <name> onestatus`, `rc.subr` prints `eval: cannot open /var/run/<name>.pid: Permission denied` alongside `<name> is not running.` and exits `1`—even while the daemon is healthy and running.
- **Observed Live Symptom:** On the first live `s2 doctor` run as standard user `test` on `test-freebsd`, `services/cron` (PID `2762`) and `services/syslogd` (PID `2519`) both raised false `[WARNING] [SERVICE_NOT_CRASHED]` anomalies (`rc.d enabled daemon is not running`).
- **Adapter Decision:** Inspect the entire combined stdout+stderr of `service <name> onestatus` for `permission denied` or `cannot open ... .pid` before honoring `is not running`. Return `RcStatusParse::Unknown` in that case so `synthesize_rc_services` falls back cleanly to `ps -axo pid,ppid,rss,comm` matching the script's `command=` basename or service name. Verified on `test-freebsd`: both `cron` and `syslogd` resolved to `up` with real PIDs, bringing `s2 doctor` to `OK (0 anomalies)` across 214 entities.
- **Capability Handle:** `rc_d`
- **Code & Test Anchor:**
  - `crates/s2-adapter-freebsd/src/services.rs`: `parse_service_status_output`, `synthesize_rc_services`
  - Unit test: `handles_0600_pidfile_permission_denied_dummy_milestones_and_daemon8_supervisor`

---

### 4. `rc.d` Dummy Ordering Milestones (`DAEMON`, `LOGIN`, `NETWORKING`) Steal Unrelated Process PIDs

- **OS Quirk / Trap:** FreeBSD ships all-uppercase dummy ordering barrier scripts in `/etc/rc.d/` (`DAEMON`, `FILESYSTEMS`, `LOGIN`, `NETWORKING`, `SERVERS`) containing only `# PROVIDE:`/`# REQUIRE:` dependency comments and no `command=`. They are never enabled in `service -e`, yet exist in `service -l`.
- **Observed Live Symptom:** On `test-freebsd`, running a fallback process-name match against all `service -l` scripts caused `DAEMON` to match `/usr/sbin/daemon` (PID `17928`, supervising `suzu`) and `LOGIN` to match console `login` (PID `3055`), reporting dummy ordering barriers as `up` services with stolen PIDs.
- **Adapter Decision:** Guard process-table matching strictly behind `!is_oneshot_rc_script(sc)`. One-shot boot scripts and dummy ordering milestones retain their `# PROVIDE:`/`# REQUIRE:` edges in the dependency graph without ever matching arbitrary processes from `ps`.
- **Capability Handle:** `rc_d`
- **Code & Test Anchor:**
  - `crates/s2-adapter-freebsd/src/services.rs`: `is_oneshot_rc_script`, `synthesize_rc_services`
  - Unit test: `handles_0600_pidfile_permission_denied_dummy_milestones_and_daemon8_supervisor`

---

### 5. `daemon(8)`-Supervised Ports (`koi`, `suzu`) Hold Memory & Sockets in the Direct Child PID

- **OS Quirk / Trap:** FreeBSD port/package `rc.d` scripts idiomatically supervise background services via `/usr/sbin/daemon -p /var/run/<svc>.pid ...`. The PID file—and therefore `service <name> onestatus`—points to the tiny `~2 MiB` `daemon(8)` supervisor process, while the direct child process (`ppid == supervisor_pid`) holds the real working set and all listening sockets.
- **Observed Live Symptom:** On `test-freebsd`, `koi` (supervisor PID `18728`, child PID `18729`) initially reported `working_set_mb: 2`, `exposure: none`, and `0` listening ports even though `koi` was holding `48 MiB` RAM and listening on `*:443`, `*:5642`, `*:5643`, `127.0.0.1:53`, and `127.0.0.1:5641`. Likewise `suzu` (`17928` → `17929`) missed its `127.0.0.1:7899` loopback exposure.
- **Adapter Decision:** Query `ps -axo pid,ppid,rss,comm` in `query_ps_brief`. When a service PID belongs to `daemon(8)`, aggregate direct children's RSS into `working_set_mb`, and always merge direct children's listening sockets and worst-case `ServiceExposure` into the parent service record. On `test-freebsd`, `koi` immediately surfaced `50 MiB` + `wildcard` exposure and `suzu` surfaced `11 MiB` + `loopback` exposure.
- **Capability Handle:** `rc_d`
- **Code & Test Anchor:**
  - `crates/s2-adapter-freebsd/src/services.rs`: `PsBrief`, `parse_ps_brief`, `synthesize_rc_services`
  - Unit test: `handles_0600_pidfile_permission_denied_dummy_milestones_and_daemon8_supervisor`

---

### 6. Unprivileged `sockstat -46l` Reveals Real Root PIDs & Native OSS Needs Zero Audio Daemon

- **OS Quirk / Trap:** Two pleasant FreeBSD contrasts compared to Linux:
  1. Unlike Linux `/proc/<root-pid>/fd/*` (`EACCES` for non-root callers), FreeBSD's `sockstat -46l` and `sockstat -46c` report real PIDs and command names (`sshd`, `koi`, `suzu`) even when run as an unprivileged user.
  2. FreeBSD's kernel Open Sound System (OSS) exposes all audio hardware directly via `/dev/sndstat`, `/dev/mixer<N>`, and `sysctl hw.snd.default_unit` without requiring PulseAudio or PipeWire to be running.
- **Observed Live Symptom:** On `test-freebsd` as unprivileged user `test`, all 9 listening sockets resolved cleanly with real PIDs (`sshd=2753`, `koi=18729`, `suzu=17929`), and `s2 get system.audio` discovered all 3 endpoints (`pcm0` Realtek ALC225 `vol=0.85`, `pcm1` Line-out, `pcm2` Intel Gemini Lake HDMI/DP) straight from OSS even with no desktop user logged in.
- **Adapter Decision:** Use `sockstat -46l`/`-46c` as the primary socket source (normalizing `*` to `0.0.0.0`/`::` wildcard exposure), and implement `system.audio` directly over `/dev/sndstat` + `mixer` (`freebsd/oss-mixer`), omitting `system.audio*` cleanly from `s2 capabilities` on truly headless hosts with zero `pcm*` devices.
- **Capability Handle:** `sockstat_sockets`, `oss_mixer`
- **Code & Test Anchor:**
  - `crates/s2-adapter-freebsd/src/sockets.rs`: `parse_sockstat_output`, `merge_sockstat_tables`, `read_sockets`
  - `crates/s2-adapter-freebsd/src/namespaces.rs`: `parse_sndstat`, `parse_mixer_output`, `read_audio_state`
  - Unit tests: `parses_freebsd_sockstat_listen_and_connected_tables`, `parses_sndstat_mixer_and_plans_oss_dry_run_mutations`, `honest_capability_catalog_omits_audio_when_sndstat_empty_and_omits_desktop_theme`

---

### 7. FreeBSD Same-UID `SO_REUSEPORT` Forces Unprivileged mDNS Onto `udp6 *:5353` Only

- **OS Quirk / Trap:** When a privileged service such as `root koi` already holds `udp4 *:5353`, FreeBSD's stricter BSD `SO_REUSEPORT` UID enforcement prevents an unprivileged user's `mdns-sd` process from sharing `udp4 *:5353`. `mdns-sd` silently falls back to binding only `udp6 *:5353`, and `ServiceInfo::get_addrs_on_intf(intf)` emits **only** AAAA (`fd1c:...` ULA) records on that IPv6 interface—even when `s2 serve` is bound to IPv4 `0.0.0.0:7722`.
- **Observed Live Symptom:** On `test-freebsd` with `root koi` running and `ifconfig_re0_ipv6="inet6 accept_rtadv"`, `s2 lan cards` on Windows discovered `test-freebsd` via IPv6 multicast with `address = fd1c:be13:...`, causing `s2 lan/test-freebsd storage` to time out against port `7722`. Passing an explicit IPv4-only address without `.enable_addr_auto()` caused `mdns-sd` to drop announcements completely on `udp6 *:5353`.
- **Adapter Decision:** Keep `.enable_addr_auto()` in `s2-fleet/src/advertise.rs` so mDNS remains reachable over whichever IP family could bind port `5353`, and simultaneously embed a lightweight `ip4=<lan-ipv4>` hint in the mDNS TXT record discovered via a zero-packet UDP route lookup (`UdpSocket::connect`). On the browser side (`s2-fleet/src/lib.rs`), promote a valid non-loopback `ip4` TXT hint whenever mDNS resolves only an IPv6 address, and never allow a later IPv6-only resolution to overwrite an existing IPv4 peer card. Verified live: `test-freebsd` resolves over its IPv4 LAN address across all 7 fleet nodes and answers `s2 lan/test-freebsd storage`, `memory`, and `doctor` with zero failures.
- **Capability Handle:** `s2-fleet` mDNS cross-OS dual-stack advertisement (`ip4` TXT hint)
- **Code & Test Anchor:**
  - `crates/s2-fleet/src/advertise.rs`: `detect_primary_lan_ipv4`, `build_service_info`
  - `crates/s2-fleet/src/lib.rs`: `service_info_to_card`, `browse_mdns_cards`
  - Unit test: `ipv6_only_service_info_uses_txt_ip4_hint`

---

### 8. FreeBSD 15.2 `vt(4)` Removed `syscons` `vidcontrol -p` (`CONS_SCRSHOT`)

- **OS Quirk / Trap:** Legacy FreeBSD `syscons(4)` allowed dumping virtual terminal screen contents via `vidcontrol -p </dev/ttyv0` (`CONS_SCRSHOT`). Modern FreeBSD (`kern.vty: vt`, default on FreeBSD 15.2) removed `-p` from `vidcontrol` and does not expose a general read-only text screen-buffer dump device equivalent to Linux `/dev/vcsa*`.
- **Observed Live Symptom:** Live probing on `test-freebsd` (FreeBSD 15.2-RELEASE, `kern.vty: vt`) returned `vidcontrol: illegal option -- p`.
- **Adapter Decision:** Fail honest — do not shell out to `vidcontrol -p` or fabricate console contents on FreeBSD `vt(4)`. Leave `PlatformAdapter::namespace_console_vts` / `namespace_console_screen` returning explicit `CapabilityUnavailable` (`Unsupported`) on FreeBSD.
- **Capability Handle:** `system.console` *(honestly unsupported on `vt(4)`)*
- **Code & Test Anchor:**
  - `crates/s2-engine/src/adapter.rs`: default `PlatformAdapter::namespace_console_screen` / `namespace_console_vts`

---

### 9. Cold-Cache `service -e` (`rcorder`) >5s Timeout Surfaced Honestly as `Indeterminate`

- **OS Quirk / Trap:** FreeBSD's `service -e` invokes `rcorder` across all `/etc/rc.d/*` and `/usr/local/etc/rc.d/*` scripts. On low-power thin-client storage right after heavy compilation or disk I/O, `service -e` can occasionally exceed a tight `5000ms` subprocess timeout.
- **Observed Live Symptom:** On `test-freebsd` (Wyse 5070 Pentium J5005) immediately after a 6-minute release compile, `s2 doctor` hit `failed to execute 'service -e': 'service' timed out after 5000ms`. Thanks to S2-01's 3-state health verdict, instead of silently claiming `OK (0 anomalies)`, S² accurately reported `health: INDETERMINATE (coverage=partial, 4/5 domains complete)` with the exact `services` timeout gap.
- **Adapter Decision:** Preserve strict `ObservationCoverage` propagation so any subprocess timeout degrades health to `Indeterminate` (never false `Ok`), and track raising/caching `service -e` in follow-up tuning (`CONTINUATION.md`).
- **Capability Handle:** `rc_d`, `observation_coverage`
- **Code & Test Anchor:**
  - `crates/s2-adapter-freebsd/src/services.rs`: `read_services`
  - `crates/s2-engine/src/adapter.rs`: `collect_host_audit`, `aggregate_doctor_report`
