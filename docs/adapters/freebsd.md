# FreeBSD adapter lessons and capability decisions (`s2-adapter-freebsd`)

The [provider modules](../../crates/s2-adapter-freebsd/src/) implement the [context traits](../../crates/s2-engine/src/adapter/platform/). Keep OSS discovery in `audio.rs` and console evidence in `console.rs`. Preserve explicit limits on screen visibility and device access.

The observations below record specific configurations. Use the [resource manifest](../namespaces/MANIFEST.md) to find the current address and [the playbook](ADAPTER_PLAYBOOK.md) to reproduce a finding.

- Adapter ID: `freebsd/sysctl+zfs+rcd`
- Verified hardware target: `node-freebsd` (FreeBSD 15.2-RELEASE `amd64`, Dell Wyse 5070 thin client, Intel Pentium Silver J5005 4c/4t, 8 GiB DRAM, 64 GB SATA Flash `ada0`, ZFS `zroot` with 12 datasets + `/boot/efi`, Intel UHD Graphics 605 `vgapci0`, Realtek GbE `re0` `1000baseT <full-duplex>`, Intel CNVi WiFi `iwm0`, Realtek ALC225 OSS audio `pcm0`/`pcm1`/`pcm2`, `rc.d` init, `koi` local mesh `https://s2.node-freebsd.internal`, `lightdm` + `Xorg`)
- Execution approach: `#![forbid(unsafe_code)]`, zero third-party dependencies, compiles and unit-tests on Windows, Linux, and FreeBSD (`cargo test --workspace`), driven by batched `sysctl`, `zpool`, `geom`, `pciconf`, `ifconfig`, `service`/`rc.d`, `sockstat`, `/dev/sndstat`, and `mixer` with bounded subprocess timeouts.

## Capability handle map

Declared cold (no hardware probing) in `crates/s2-adapter-freebsd/src/identity.rs`:

| Capability handle | Advertising status | Subsystem / scope |
| :--- | :--- | :--- |
| `sysctl` | Advertised (`identity.rs`) | Batched `sysctl` host identity, CPU `kern.cp_time` delta, uptime, load average, and VM page counters (`host.rs`, `memory.rs`) |
| `zfs_arc` | Advertised (`identity.rs`) | Reclaimable ZFS ARC (`kstat.zfs.misc.arcstats.size - arcstats.c_min`) subtracted from `vm.stats.vm.v_wire_count` so ZFS cache does not trigger false DRAM pressure (`memory.rs`) |
| `zfs_pool_dedup` | Advertised (`identity.rs`) | Collapses multi-dataset ZFS pools (`zroot/ROOT/default`, `zroot/home`, `zroot/usr/src`, ...) into one `StorageVolume` per pool using exact `zpool list -Hp` capacity and `vss_capable: true` (`storage.rs`) |
| `geom_disks` | Advertised (`identity.rs`) | Physical disk bus inference (`nvme`/`sata`/`usb`/`virtual_bus`) and hardware drive model enrichment via `geom disk list` (`storage.rs`, `devices.rs`) |
| `pciconf_topology` | Advertised (`identity.rs`) | PCI device inventory via `pciconf -lv` joined with `ifconfig -a` NIC link speed/duplex/status and `geom` disk exports (`devices.rs`) |
| `rc_d` | Advertised (`identity.rs`) | Native `rc.d` service catalog (`service -e`/`-l`), `# PROVIDE:`/`# REQUIRE:` dependency graph, transitive blast radius, dry-run plans, `0600` PID-file `ps` fallback, and `daemon(8)` supervisor child aggregation (`services.rs`) |
| `sockstat_sockets` | Advertised (`identity.rs`) | Live listening and connected TCP/UDP socket table via `sockstat -46l`/`-46c` with real PIDs and command names even for unprivileged callers (`sockets.rs`) |
| `oss_mixer` | Advertised (`identity.rs`) | Native FreeBSD OSS audio via `/dev/sndstat`, `mixer -f /dev/mixer<N>`, and `sysctl hw.snd.default_unit` (omitted when zero `pcm*` endpoints exist) (`audio.rs`) |

## Recorded lessons

### 1. ZFS ARC inflates `vm.stats.vm.v_wire_count` into false DRAM pressure

- OS quirk / trap: on ZFS-on-root FreeBSD systems, the ZFS Adaptive Replacement Cache (ARC) is counted inside wired kernel memory (`vm.stats.vm.v_wire_count`). A naive `used = active + wire` calculation counts gigabytes of reclaimable ZFS read cache as hard application memory usage.
- Observed live symptom: on `node-freebsd` (8 GiB DRAM, ZFS `zroot`), `kstat.zfs.misc.arcstats.size` routinely grew above `2.0 GiB` during compilation and file reads, inflating wired memory usage and risking false `memory.dram` pressure alerts while `~5.8 GiB` of DRAM was reclaimable.
- Adapter decision: query VM counters and `kstat.zfs.misc.arcstats.{size,c_min}` in one batched `sysctl -i` call (`-i` tolerates UFS-only hosts without ZFS OIDs). Compute `reclaimable_arc = arc_size.saturating_sub(arc_c_min)`, subtract `reclaimable_arc` from `wired_bytes`, and report `used_mb + available_mb == total_mb`.
- Capability handle: `zfs_arc`
- Code and test anchor:
  - `crates/s2-adapter-freebsd/src/memory.rs`: `parse_memory_sysctl`, `memory_pools_from_sysctl`, `read_memory_pools`
  - Unit tests: `zfs_arc_reclaimable_accounting_prevents_false_memory_pressure`, `ufs_only_host_without_zfs_arc_oids_computes_cleanly`

### 2. Multi-dataset ZFS pools inflate storage capacity 10x-12x in `df -kT`

- OS quirk / trap: default FreeBSD ZFS-on-root installations create ~12 datasets sharing one physical zpool (`zroot/ROOT/default`, `zroot/home`, `zroot/tmp`, `zroot/usr/ports`, `zroot/usr/src`, `zroot/var/audit`, `zroot/var/crash`, `zroot/var/log`, `zroot/var/mail`, `zroot/var/tmp`, etc.). Every dataset row in `df -kT` reports the full pool size.
- Observed live symptom: on `node-freebsd` (one 64 GB SATA flash `ada0` backing `zroot`), summing `df -kT` rows without deduplication multiplies reported storage 12x (`58 GiB` to `~700 GiB`) and clutters `s2 storage.volume.inventory` with a dozen duplicate rows.
- Adapter decision: group all `zfs` rows by pool name (`dataset.split('/').next()`), collapse each pool into one `StorageVolume` anchored at `/` (or shortest mount path), read authoritative pool size and free bytes from `zpool list -Hp -o name,size,alloc,free`, enrich the label with the physical GEOM disk model plus `(zfs: N datasets)`, and set `vss_capable = true` for native ZFS snapshots. Skip pseudo-filesystems (`devfs`, `fdescfs`, `procfs`, `tmpfs`, `linprocfs`, `linsysfs`, `nullfs`).
- Capability handle: `zfs_pool_dedup`
- Code and test anchor:
  - `crates/s2-adapter-freebsd/src/storage.rs`: `parse_df_kt`, `parse_zpool_list_hp`, `parse_geom_disk_list`, `build_storage_volumes`
  - Unit test: `deduplicates_12_zfs_datasets_into_single_pool_with_vss_and_geom_label`

### 3. Base `rc.d` daemons (`cron`, `syslogd`, `devd`) use `0600 root:wheel` PID files

- OS quirk / trap: several base FreeBSD daemons write `/var/run/*.pid` with mode `0600 root:wheel` (`/var/run/cron.pid`, `/var/run/syslog.pid`, `/var/run/devd.pid`). When an unprivileged user runs `service <name> onestatus`, `rc.subr` prints `eval: cannot open /var/run/<name>.pid: Permission denied` alongside `<name> is not running.` and exits `1`, even while the daemon is healthy and running.
- Observed live symptom: on the first live `s2 doctor` run as standard user `test` on `node-freebsd`, `services/cron` (PID `2762`) and `services/syslogd` (PID `2519`) both raised false `[WARNING] [SERVICE_NOT_CRASHED]` anomalies (`rc.d enabled daemon is not running`).
- Adapter decision: inspect combined stdout and stderr from `service <name> onestatus` for `permission denied` or `cannot open ... .pid` before honoring `is not running`. Return `RcStatusParse::Unknown` so `synthesize_rc_services` falls back to `ps -axo pid,ppid,rss,comm` matching the script's `command=` basename or service name. On `node-freebsd`, both `cron` and `syslogd` resolved to `up` with real PIDs, bringing `s2 doctor` to `OK (0 anomalies)` across 214 entities.
- Capability handle: `rc_d`
- Code and test anchor:
  - `crates/s2-adapter-freebsd/src/services.rs`: `parse_service_status_output`, `synthesize_rc_services`
  - Unit test: `handles_0600_pidfile_permission_denied_dummy_milestones_and_daemon8_supervisor`

### 4. `rc.d` dummy ordering milestones (`DAEMON`, `LOGIN`, `NETWORKING`) steal unrelated process PIDs

- OS quirk / trap: FreeBSD ships all-uppercase dummy ordering barrier scripts in `/etc/rc.d/` (`DAEMON`, `FILESYSTEMS`, `LOGIN`, `NETWORKING`, `SERVERS`) containing only `# PROVIDE:`/`# REQUIRE:` dependency comments and no `command=`. They are never enabled in `service -e`, yet appear in `service -l`.
- Observed live symptom: on `node-freebsd`, running a fallback process-name match against all `service -l` scripts caused `DAEMON` to match `/usr/sbin/daemon` (PID `17928`, supervising `suzu`) and `LOGIN` to match console `login` (PID `3055`), reporting dummy ordering barriers as `up` services with stolen PIDs.
- Adapter decision: guard process-table matching strictly behind `!is_oneshot_rc_script(sc)`. One-shot boot scripts and dummy ordering milestones keep their `# PROVIDE:`/`# REQUIRE:` edges in the dependency graph without matching arbitrary processes from `ps`.
- Capability handle: `rc_d`
- Code and test anchor:
  - `crates/s2-adapter-freebsd/src/services.rs`: `is_oneshot_rc_script`, `synthesize_rc_services`
  - Unit test: `handles_0600_pidfile_permission_denied_dummy_milestones_and_daemon8_supervisor`

### 5. `daemon(8)`-supervised ports (`koi`, `suzu`) hold memory and sockets in the direct child PID

- OS quirk / trap: FreeBSD port and package `rc.d` scripts commonly supervise background services via `/usr/sbin/daemon -p /var/run/<svc>.pid ...`. The PID file (and therefore `service <name> onestatus`) points to the `~2 MiB` `daemon(8)` supervisor process, while the direct child process (`ppid == supervisor_pid`) holds the real working set and all listening sockets.
- Observed live symptom: on `node-freebsd`, `koi` (supervisor PID `18728`, child PID `18729`) initially reported `working_set_mb: 2`, `exposure: none`, and `0` listening ports even though `koi` held `48 MiB` RAM and listened on `*:443`, `*:5642`, `*:5643`, `127.0.0.1:53`, and `127.0.0.1:5641`. Likewise `suzu` (`17928` to `17929`) missed its `127.0.0.1:7899` loopback exposure.
- Adapter decision: query `ps -axo pid,ppid,rss,comm` in `query_ps_brief`. When a service PID belongs to `daemon(8)`, add direct children's RSS into `working_set_mb`, and merge direct children's listening sockets and worst-case `ServiceExposure` into the parent service record. On `node-freebsd`, `koi` then reported `50 MiB` plus `wildcard` exposure and `suzu` reported `11 MiB` plus `loopback` exposure.
- Capability handle: `rc_d`
- Code and test anchor:
  - `crates/s2-adapter-freebsd/src/services.rs`: `PsBrief`, `parse_ps_brief`, `synthesize_rc_services`
  - Unit test: `handles_0600_pidfile_permission_denied_dummy_milestones_and_daemon8_supervisor`

### 6. Unprivileged `sockstat -46l` reveals real root PIDs and native OSS needs no audio daemon

- OS quirk / trap: two FreeBSD differences compared to Linux:
  1. Unlike Linux `/proc/<root-pid>/fd/*` (`EACCES` for non-root callers), FreeBSD's `sockstat -46l` and `sockstat -46c` report real PIDs and command names (`sshd`, `koi`, `suzu`) even for unprivileged users.
  2. FreeBSD's kernel Open Sound System (OSS) exposes audio hardware directly via `/dev/sndstat`, `/dev/mixer<N>`, and `sysctl hw.snd.default_unit` without requiring PulseAudio or PipeWire.
- Observed live symptom: on `node-freebsd` as unprivileged user `test`, all 9 listening sockets resolved with real PIDs (`sshd=2753`, `koi=18729`, `suzu=17929`), and `s2 get system.audio` discovered all 3 endpoints (`pcm0` Realtek ALC225 `vol=0.85`, `pcm1` Line-out, `pcm2` Intel Gemini Lake HDMI/DP) straight from OSS even with no desktop user logged in.
- Adapter decision: use `sockstat -46l`/`-46c` as the primary socket source (normalizing `*` to `0.0.0.0`/`::` wildcard exposure), and implement `system.audio` directly over `/dev/sndstat` and `mixer` (`freebsd/oss-mixer`), omitting `system.audio*` from `s2 capability.inventory` on headless hosts with zero `pcm*` devices.
- Capability handle: `sockstat_sockets`, `oss_mixer`
- Code and test anchor:
  - `crates/s2-adapter-freebsd/src/sockets.rs`: `parse_sockstat_output`, `merge_sockstat_tables`, `read_sockets`
  - `crates/s2-adapter-freebsd/src/audio.rs`: `parse_sndstat`, `parse_freebsd_mixer`, `build_oss_audio_devices`
  - Unit tests: `parses_freebsd_sockstat_listen_and_connected_tables`, `parses_sndstat_mixer_and_plans_oss_dry_run_mutations`, `honest_capability_catalog_omits_audio_when_sndstat_empty_and_omits_desktop_theme`

### 7. FreeBSD same-UID `SO_REUSEPORT` forces unprivileged mDNS onto `udp6 *:5353` only

- OS quirk / trap: when a privileged service such as `root koi` already holds `udp4 *:5353`, FreeBSD's BSD `SO_REUSEPORT` UID check prevents an unprivileged user's `mdns-sd` process from sharing `udp4 *:5353`. `mdns-sd` falls back to binding only `udp6 *:5353`, and `ServiceInfo::get_addrs_on_intf(intf)` emits only AAAA (`fd1c:...` ULA) records on that IPv6 interface even when `s2 serve` binds IPv4 `0.0.0.0:7722`.
- Observed live symptom: on `node-freebsd` with `root koi` running and `ifconfig_re0_ipv6="inet6 accept_rtadv"`, `s2 peer.inventory` on Windows discovered `node-freebsd` over IPv6 multicast with `address = fd1c:be13:...`, causing `s2 fleet/node-freebsd storage` to time out against port `7722`. Passing an explicit IPv4-only address without `.enable_addr_auto()` caused `mdns-sd` to drop announcements completely on `udp6 *:5353`.
- Adapter decision: keep `.enable_addr_auto()` in `s2-fleet/src/advertise.rs` so mDNS stays reachable over whichever IP family bound port `5353`, and embed an `ip4=<lan-ipv4>` hint in the mDNS TXT record discovered via a zero-packet UDP route lookup (`UdpSocket::connect`). On the browser side (`s2-fleet/src/card.rs`), promote a valid non-loopback `ip4` TXT hint whenever mDNS resolves only an IPv6 address, and never let a later IPv6-only resolution overwrite an existing IPv4 peer card. On the 7-node fleet, `node-freebsd` resolves over its IPv4 LAN address and answers `s2 fleet/node-freebsd storage`, `memory`, and `doctor` with zero failures.
- Capability handle: `s2-fleet` mDNS cross-OS dual-stack advertisement (`ip4` TXT hint)
- Code and test anchor:
  - `crates/s2-fleet/src/advertise.rs`: `detect_primary_lan_ipv4`, `build_service_info`
  - `crates/s2-fleet/src/card.rs` (`service_info_to_card`) and `crates/s2-fleet/src/discovery.rs` (`browse_mdns_cards`)
  - Unit test: `ipv6_only_service_info_uses_txt_ip4_hint`

### 8. FreeBSD 15.2 `vt(4)` removed `syscons` `vidcontrol -p` (`CONS_SCRSHOT`)

- OS quirk / trap: legacy FreeBSD `syscons(4)` allowed dumping virtual terminal screen contents via `vidcontrol -p </dev/ttyv0` (`CONS_SCRSHOT`). Modern FreeBSD (`kern.vty: vt`, default on FreeBSD 15.2) removed `-p` from `vidcontrol` and does not expose a general read-only text screen-buffer dump device equivalent to Linux `/dev/vcsa*`.
- Observed live symptom: live probing on `node-freebsd` (FreeBSD 15.2-RELEASE, `kern.vty: vt`) returned `vidcontrol: illegal option -- p`.
- `system.console.inventory` uses `vidcontrol -i active` on a ttyv device and `stty -f /dev/ttyvN size` to report the active VT and geometry. The device suffix is zero-based hexadecimal and the active index is one-based. `readable=false` means no cursor or screen data was observed. `system.console.screen` stays unavailable.
- See [console.rs](../../crates/s2-adapter-freebsd/src/console.rs).

### 9. Cold-cache `service -e` (`rcorder`) >5s timeout surfaced as `Indeterminate`

- OS quirk / trap: FreeBSD's `service -e` runs `rcorder` across all `/etc/rc.d/*` and `/usr/local/etc/rc.d/*` scripts. On low-power thin-client storage right after heavy compilation or disk I/O, `service -e` can exceed a `5000ms` subprocess timeout.
- Observed live symptom: on `node-freebsd` (Wyse 5070 Pentium J5005) right after a 6-minute release compile, `s2 doctor` hit `failed to execute 'service -e': 'service' timed out after 5000ms`. With S2-01's 3-state health verdict, instead of reporting `OK (0 anomalies)`, S² reported `health: INDETERMINATE (coverage=partial, 4/5 domains complete)` with the exact `services` timeout gap.
- Adapter decision: preserve strict `ObservationCoverage` propagation so any subprocess timeout degrades health to `Indeterminate` (never false `Ok`), and track raising or caching `service -e` in follow-up tuning (`CONTINUATION.md`).
- Capability handle: `rc_d`, `observation_coverage`
- Code and test anchor:
  - `crates/s2-adapter-freebsd/src/services.rs`: `read_services`
  - `crates/s2-engine/src/adapter/audit.rs`: `collect_host_audit`, `aggregate_doctor_report`

### Checking optional media and session providers

Run `s2 get recording.inventory` before requesting samples. Playback-only devices can have DSP nodes. Only endpoints marked for recording by `/dev/sndstat` qualify. `fstat` provides evidence of read-open descriptors. Lack of permission can leave activity unknown. Audio input requires FFmpeg with OSS support. A local 8-bit non-interlaced PNG can be decoded directly, even on an installation without FFmpeg.

A graphical login on another terminal does not grant a machine service desktop access. In an authorized X11 session, use `xrandr` with FFmpeg X11 capture and `xclip` or `xsel` for clipboard reads. Wayland capture uses `grim` on supporting compositors and clipboard reads use `wl-paste`. The clipboard adapter is read-only. Keep display and clipboard access local.

Machine services may have a minimal `PATH`. Provider discovery also checks `LOCALBASE/bin` and `LOCALBASE/sbin`, including the standard `/usr/local` locations. Check `da` disks as well as `ada` and NVMe disks.

### X11 desktops without active monitor outputs

A signed-in desktop can have a viewable X screen while `xrandr --listmonitors` reports zero. In that session `s2 display.inventory` returns zero monitor rows. An unkeyed `s2 display.capture` or `s2 display.preview` reads the native X screen through FFmpeg when `xprop -root _NET_CURRENT_DESKTOP` confirms the desktop property. A request for a particular monitor still requires that active output. The caller must already have X access. Keep the machine service outside the desktop session.

For recording, check `cat /dev/sndstat`, `mixer -a` and USB audio enumeration before changing drivers. An input-capable codec can expose only playback if no recording path is configured. Verify a real microphone is connected, check firmware microphone settings for an analog headset, and confirm that OSS lists a recording endpoint before requesting samples.

### Verifying same-version backports

Use `s2 update plan install scope=security --json` for a read-only review of local VuXML package findings. Inspect `current.evidence`. The raw counts are `affected_packages` and `raw_findings`. Each issue is either `verified_backport` or `outstanding` with a reason. A package with even one outstanding issue contributes to `outstanding_packages`. Counts include all issues. Check `findings_truncated` and `cves_incomplete` before treating the detail list as complete. The preview returns up to 128 issues and 64 CVEs per issue. Use `pkg audit --raw=json` for full native details.

**Trust model.** Treat `/usr/local/etc/s2/security-backports.json` as an administrator's approval of a tested build. Generate it from independently reviewed local build outputs, never by copying the current host's hashes. Include every file required for each fix, including packaged bytecode. The manifest, payload files and parent directories must be root-owned, without symlinks or group or other write permission. The service needs only read access. Use a root-owned staging file in the same directory, verify its digest, then rename it into place. The next preview reads it afresh.

The template below uses placeholders for the two lowercase, 64-character SHA-256 values.

```json
{
  "schema": 1,
  "packages": [{
    "name": "example",
    "version": "1.0_1",
    "origin": "devel/example",
    "built_by": "reviewed-build-1",
    "base_sha256": "<original package digest>",
    "cves": ["CVE-2025-1000"],
    "files": [
      { "path": "/usr/local/lib/example", "sha256": "<patched file digest>" }
    ]
  }]
}
```

The [verifier](../../crates/s2-adapter-freebsd/src/packages/security/backports.rs) requires exact package name, version, origin, `built_by`, `base_sha256` and the ordered comma-separated `security_backports` annotation. It checks each path against the package's own file list before hashing with `/sbin/sha256`. This native validation happens before a row can be trusted. Generic query filters cannot establish package ownership or verify filesystem contents. The manifest accepts up to 64 KiB, 32 distinct packages, 64 unique CVEs per package and 128 distinct absolute files under `/usr/local/` in total. Each file is limited to 64 MiB. Native checks share the preview's 15-second budget.

Missing or invalid proof leaves issues outstanding. A file mismatch invalidates that package's entire proof. A new or unidentified issue remains outstanding even when the package proof matches. An issue naming multiple CVEs needs coverage for all of them. Fixes to a proof require independent build and behavior checks. Remove obsolete entries after vendor upgrades. This check confirms the approved files at review time. It does not rerun behavioral tests, refresh VuXML or assess the base system.
