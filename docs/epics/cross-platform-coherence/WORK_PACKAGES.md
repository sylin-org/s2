# Work Packages — Cross-Platform Coherence & Real-OS Parity

---

## Wave 1 — Core Infrastructure, Trust, IPC, Daemon & Release Parity

### WP-C1.1 (Koi) — Real OS Network Posture Detection (Linux, FreeBSD, macOS)
**Problem:** `crates/koi/src/platform/network_posture.rs` detects `NetworkProfile` on Windows (`Get-NetConnectionProfile`), while `linux_on()`, `bsd_on()` (FreeBSD), and `macos_on()` hardcode `NetworkProfile::Unknown`, pausing `_koi-door._tcp` on every fresh Unix host.
**Requirements:**
1. Empirically probe `freebsd-x64`, `debian-x64` (Debian), `cachyos-x64` (Arch/NM/firewalld?), `alpine-x64`, and `bluefin-x64` (read-only SSH) to confirm actual OS signals before writing parsers.
2. Add a pure shared `classify_unix_profile(zone, is_wireless, is_portable_chassis, gateway_ip, gateway_mac) -> NetworkProfile` in `network_posture.rs` (preserving its `std`+`serde`-only boundary law):
   - Explicit public zone (`public`, `external`, `dmz`, `drop`, `block`) → `Public`.
   - Explicit private zone (`home`, `internal`, `trusted`, `work`) → `Private`.
   - Wired Ethernet (`is_wireless == Some(false)`) + non-portable chassis (`is_portable_chassis == Some(false)`) + RFC 1918 private gateway IP + valid unicast `gw-mac:` → `Private`.
   - Wireless, portable laptop/tablet without an explicit private zone, non-private gateway, or unresolved MAC → `Unknown` (safely paused).
3. Implement real detectors in:
   - `crates/koi/src/platform/freebsd.rs`: `ifconfig <iface>` (wired vs `802.11`/`wlan`), `kenv smbios.chassis.type` + `sysctl -n kern.vm_guest` (stationary/VM vs portable).
   - `crates/koi/src/platform/linux/mod.rs`: `/sys/class/net/<iface>/{wireless,phy80211}`, `/sys/class/dmi/id/chassis_type` + VM/container check, and optional active `firewall-cmd`/`nmcli` zone lookup when present.
   - `crates/koi/src/platform/macos.rs`: `ifconfig`/`networksetup` wired vs Wi-Fi + `sysctl -n hw.model` (`MacBook*` vs stationary Mac).
4. Keep `evaluate_home_safety()` strict (zero `--relaxed` bypasses; pinned `trusted_fingerprints` still block away networks).
5. Add unit tests using authentic captured outputs from `freebsd-x64` and Linux lab hosts covering stationary wired LAN, Wi-Fi laptop, public/private zones, non-RFC1918 gateway, and away-network MAC drift.

### WP-C1.2 (Koi) — `KOI/2` IPC Privilege Parity (Windows Two-Tier Pipe + Unix `--service-user`), Uninstall Cleanup & FreeBSD Split-DNS
**Problems:**
- Windows `crates/koi/src/surfaces/mesh/windows.rs` multiplexes outbound `connect` and privileged inbound `accept` onto one `SYSTEM`-only `\\.\pipe\koi-mesh-v1`, causing `Access is denied (os error 5)` for every non-elevated Windows user (unlike Unix where `koi-mesh.sock` is `0o666` for all local users and `koi-member-<prefix>.sock` is `0o600` root-only).
- Unix `crates/koi/src/surfaces/mesh/unix.rs:14` and `crates/koi-wire/src/member/ipc.rs:15-26` hardcode `uid == 0`, breaking `koi install --service-user <user>`.
- `apply_uninstall_impl` on Windows, FreeBSD, and Linux never cleans up Koi-managed Web Root CAs, registry receipts (`HKLM:\SOFTWARE\Koi\Trust`), or split-DNS rules — causing `Another CA is recorded for this suffix` when re-founding a fresh `.internal` space on Windows.
- FreeBSD `sync_split_dns_impl` (`freebsd.rs:172`) ignores `_dns_bind_port` and only writes `/etc/hosts`.
**Requirements:**
1. **Windows two-tier `KOI/2` pipe parity (strict `#![forbid(unsafe_code)]`):**
   - Grant local interactive/authenticated users (`SY`, `BA`, `IU`/`AU`, with `reject_remote_clients(true)` + deny `NU`) access to outbound `connect` on `\\.\pipe\koi-mesh-v1` (matching Unix `koi-mesh.sock` `0o666`), while keeping privileged inbound `accept` restricted to `SYSTEM` / Administrators (either via a separate privileged pipe `\\.\pipe\koi-member-v1` or strict client-privilege verification on `KOI/2 accept` — never allow an unprivileged user to hijack a system service prefix!).
   - Update `koi-wire/src/member/ipc.rs` if a second pipe is used, preserving `server_identity::verify` and full tests.
2. **Unix `--service-user` IPC parity:** Remove the hardcoded `uid: 0` assumption when Koi runs under a dedicated `--service-user` (verify ownership against the live daemon/socket UID safely while still rejecting world-writable parent dirs and symlink attacks).
3. **Clean uninstall & `koi trust install --replace`:**
   - Have `koi uninstall --machine --apply` clean up Koi-managed Web Root CA certs, Windows trust receipt keys, and split-DNS rules (NRPT, `systemd-resolved`, `/etc/resolver`, `local_unbound`/`resolvconf`, fenced `/etc/hosts`).
   - Add `koi trust install --replace` (and surface the remediation in `koi doctor` / `koi doctor --fix`) to replace a stale **Koi-issued** Web Root CA for the same suffix while still refusing to overwrite any third-party/non-Koi CA.
4. **FreeBSD split-DNS:** Probe `freebsd-x64` read-only for `local_unbound` / `resolvconf` layout; when `dns_bind_port == Some(53)` and `local_unbound` is active, write a managed forwarder drop-in (and reload cleanly) alongside `/etc/hosts` fallback, and clean it up in `remove_split_dns_impl`.

### WP-C1.3 (Koi) — First-Class `koi space` Certmesh CLI, `koi ask --json`, & README Drift Guard
**Requirements:**
1. Add typed Certmesh client methods in `koi-wire` (where clean and runtime-free DTOs apply) and add a first-class **`koi space`** command group under **Trust, Credentials & Service** in `koi --help`:
   - `koi space status [--json]`
   - `koi space create <NAME> [--suffix internal] [--machine-name <NAME>] [--save-recovery-words <PATH>] [--yes] [--json]` (0600 file permissions on Unix when saving recovery words)
   - `koi space trust-network [--json]`
   - `koi space eligible [--json]`
   - `koi space admit [PEER_ADDR...] [--all] [--keeper-hint <ADDR>] [--json]`
   - `koi space invite [--json]` / `koi space join <JOIN_STRING> [--json]`
   - `koi space accept` / `koi space ignore`
   - `koi space peers [--json]`
   - `koi space promote <NAME_OR_KEY_ID> [--json]` / `koi space demote <NAME_OR_KEY_ID> [--json]` (unambiguous name or key-ID resolution)
   - `koi space remove <NAME_OR_KEY_ID> [--apply] [--json]` (dry-run preview by default)
   - `koi space recover --words-file <PATH> [--json]`
2. Add `--json` flag to `koi ask` matching `koi doctor --json` and `koi find --json`.
3. Fix all command drift in `packaging/npm/README.md` (`koi map`, `koi ask`, `koi trust`, `koi cert`, `koi peer`, `koi space`, etc.) and update `docs/HOMELAB.md` to showcase `koi space`.
4. Add an automated regression test verifying every `koi <subcmd>` example in `packaging/npm/README.md` parses as a real subcommand of `koi`.

### WP-C1.4 (Koi) — `i686-unknown-linux-musl` Native Target & npm v11 Read-Only `vendor/` Fallback
**Requirements:**
1. Add `i686-unknown-linux-musl` static musl archive target across `packaging/release.py`, `.github/workflows/release.yml`, `packaging/publish.py`, `packaging/test_release.py`, `packaging/test_publish.py`, `crates/koi/tests/release.rs`, and `packaging/npm/{package.json,bin/install.js,test/launcher.test.js,README.md}` (`"cpu": ["x64", "arm64", "ia32"]`).
2. In `packaging/npm/bin/install.js`: check `vendor/` first; if `vendor/` is read-only (`EACCES`/`EROFS`, e.g. `sudo npm i -g` under npm v11 without `--allow-scripts`), fall back automatically to a versioned per-user cache dir (`$XDG_CACHE_HOME/sylin/koi/<version>` / `~/.cache/sylin/koi/<version>` / `%LOCALAPPDATA%\sylin\koi\<version>`) with strict pinned SHA-256 verification and atomic rename. Add unit test in `launcher.test.js`.

---

### WP-C1.5 (S²) — Unified `s2 install`/`uninstall` Across Init Systems & Adapter `substrate.rs` Parity
**Problems:** `crates/s2-cli/src/startup.rs` hardcodes systemd + `/usr/bin/{systemctl,id,crontab}` (breaking Alpine OpenRC, Void runit, NixOS), generates a FreeBSD `rc.d` script that rejects `restart`/`status` with exit 64 and sets `0o700`, uses `.create_new(true)` (breaking reinstall), and disagrees on task/unit names with ALL THREE OS adapters' `substrate.rs` (`S2-Machine` vs `S2Daemon`, user units ignored).
**Requirements:**
1. Empirically probe `alpine-x64` (OpenRC), `void-x64` (runit), `nixos-x64`, `freebsd-x64` (`rc.d`), and `debian-x64` (systemd) read-only to confirm exact init paths and conventions.
2. Refactor `crates/s2-cli/src/startup.rs` so `s2 install` / `s2 uninstall`:
   - Detects the real init system on Linux (`systemd`, `OpenRC`, `runit`) and resolves binaries via `PATH` + standard fallbacks (never hardcoding `/usr/bin/id` or `/usr/bin/systemctl`, cleanly reporting declarative/read-only guidance on NixOS/Guix).
   - Generates a proper FreeBSD `rc.d` script using `/etc/rc.subr` + `daemon(8)` + `run_rc_command "$1"` with `0o755` permissions so `service s2 status` and `service s2 restart` work natively (verify the generated script's syntax/behavior!).
   - Supports idempotent reinstall/update (atomic replace instead of `.create_new(true)` `EEXIST`).
   - Uses `StateDirectory=s2`, `LogsDirectory=s2`, and `--log-dir` cleanly on systemd (and proper env/dirs on OpenRC/runit/`rc.d`).
3. Reconcile `s2-adapter-{windows,linux,freebsd}/src/substrate.rs` with `startup.rs` so `s2 get substrate` and `s2 run substrate.restart` recognize EVERY task/unit `s2 install` creates (both `--machine` and `--user`, including `S2-Machine` / `S2-<SID>` / legacy `S2Daemon` on Windows, systemd user/system + OpenRC + runit on Linux, and `rc.d` on FreeBSD).
4. Add unit tests covering all init generators, idempotent reinstall, and `substrate.rs` detection parity.

### WP-C1.6 (S²) — Unified OS-Native State & Log Directory Resolution (Zero `$HOME` Crashes)
**Problems:** `s2 serve` crashes with `error: No home directory available` when `$HOME` is unset or read-only, and `s2-cli/main.rs`, `s2-spec/policy.rs`, and `s2-engine/operator.rs` use 3 conflicting home-dir orders.
**Requirements:**
1. Create ONE shared, well-tested OS-native directory resolver in `s2-spec` (reused by `s2-cli`, `s2-engine`, `s2-spec/policy.rs`, `s2-engine/operator.rs`, `s2-engine/history.rs`) with explicit priority:
   - Explicit CLI flag (`--log-dir`, `--history`) — never calls `HOME` lookup when provided.
   - Service/override env vars (`S2_STATE_DIR` / `S2_LOG_DIR`, systemd `STATE_DIRECTORY` / `LOGS_DIRECTORY`).
   - OS-consistent user home (`USERPROFILE` on Windows, `HOME` on Unix — never conflicting under Git Bash!).
   - Headless/root OS defaults when `$HOME` is unset (`/var/lib/s2` & `/var/log/s2` on Linux, `/var/db/s2` & `/var/log/s2` on FreeBSD, `%ProgramData%\s2` on Windows when writable).
   - Graceful fallback to stderr-only logging (single startup diagnostic) if no log dir is writable — `s2 serve` must NEVER crash because `$HOME` is unset or read-only!
2. Add regression tests with `HOME`/`USERPROFILE` cleared and with read-only directories.

### WP-C1.7 (S²) — Koi Identity Reconciliation, Dynamic Windows Broker Port, `KOI_TOKEN_FILE` Diagnostics, & Windows `SYSTEM` Honesty
**Requirements:**
1. **Hostname vs Koi `machine_name` correlation (`crates/s2-fleet/`):**
   - Prefer Koi's sanitized `machine_name` / normalize with `sanitize_dns_label` in `registration.rs`, `koi/mod.rs`, and `trust.rs`.
   - Reconcile mDNS peers and Koi verified peers sharing the same IP + port (or local machine identity) into ONE `verified` peer record (preserving verified `https_url`, never downgrading `verified` to `ambient`). Add unit tests (`windows-x64` vs `workstation-01` at `192.0.2.137:7722`).
2. **Dynamic Windows member broker port (`crates/s2-fleet/src/member.rs`, `crates/s2-web/src/member.rs`):** Pass the actual bound `s2 serve` port instead of hardcoding `127.0.0.1:7722`.
3. **`KOI_TOKEN_FILE` diagnostics (`crates/s2-fleet/src/koi/mod.rs`):** Emit a clear diagnostic warning/error when a token file is rejected for permissions instead of returning `None` silently, and support standard group-readable daemon token files (`0o640`, still rejecting world-readable `o+rwx` or group-writable `g+w`) where appropriate.
4. **Windows `SYSTEM` service honesty (`crates/s2-adapter-windows/`):**
   - In `packages.rs` (`find_winget_exe()`), also scan `C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_*` (newest valid version) so `winget` works under `NT AUTHORITY\SYSTEM`.
   - In `power.rs` / `console.rs`, detect Session 0 (`WTSGetActiveConsoleSessionId` / current session ID == 0) so `session_overview().lock_supported` honestly reports `false` under Session 0 instead of falsely claiming `true` and failing `LockWorkStation()`.

### WP-C1.8 (S²) — Linux CI Tests, `install.sh`/`install.ps1` Cleanup, `i686` Release Target & npm v11 Fallback
**Requirements:**
1. Add an `ubuntu-latest` native `cargo test --locked --workspace` job to `.github/workflows/ci.yml` so Linux adapter tests actually execute in CI!
2. Fix `scripts/install.sh` and `scripts/install.ps1` by removing the stale `../LinqR/core/linqr` existence check.
3. Promote `i686-unknown-linux-musl` (`s2-linux-i686-musl`) to a default release target across `scripts/build-release.ps1`, `.github/workflows/ci.yml` (add `i686` Clippy), `.github/workflows/release.yml`, `packaging/publish.py`, `packaging/test_publish.py`, and `packaging/npm/{package.json,bin/install.js,README.md,test/launcher.test.js}` (`"cpu": ["x64", "ia32"]`).
4. Add the same read-only `vendor/` → per-user cache fallback (`$XDG_CACHE_HOME/sylin/s2/<version>` / `~/.cache/sylin/s2/<version>` / `%LOCALAPPDATA%\sylin\s2\<version>`) with SHA-256 verification and unit test in `packaging/npm/`.
5. **Empirical Lab Smoke Test (Non-Destructive):** Build `s2-linux-i686-musl`, `s2-linux-x86_64-musl`, and `s2-freebsd-x86_64` via `scripts/build-release.ps1`, copy each into `/tmp/s2-smoke` on `debian-i686` (`i686`), `debian-x64` (`x64`), and `freebsd-x64` (`amd64`), verify `/tmp/s2-smoke --version`, `host.card`, `doctor`, and `env -i PATH=/usr/bin:/bin /tmp/s2-smoke serve --port 17722 --no-mdns` (confirming clean startup with empty `$HOME`!), then delete `/tmp/s2-smoke`. Log every observation and any new issues discovered in `LEDGER.md`!

---

## Wave 2 — Deep OS Adapter & CLI Parity (Blocked Until Coordinator Approves `Gate-C1`)

### WP-C2.1 (S²) — FreeBSD Deep Adapter Parity (`MediaAdapter`, `DesktopAdapter`, Detached Restart, `da*` Disks, `$PATH`)
1. Implement `s2-media`'s pure-Rust PNG fallback in `crates/s2-media/src/adapter.rs` (`decode_image_file`) so ALL platforms decode PNGs natively without subprocesses.
2. Implement real `MediaAdapter` hooks in `crates/s2-adapter-freebsd` backed by `ffmpeg` (when installed) and FreeBSD OSS `/dev/dsp` (`probe_media_file`, `open_media_file`, `open_h264_encoder`, `open_aac_encoder`, `open_mp3_encoder`, `decode_image_file`, `start_audio_capture`, `capture_display_screenshot`) — empirically test against `freebsd-x64` read-only to verify what tools/devices are present and degrade cleanly with explicit capability gaps when optional tools aren't installed.
3. Fix FreeBSD `substrate.rs` (`substrate.restart` detached process so CLI invocations don't kill the restart thread; consistent `Err(S2Error::Adapter)` elevation error matching Linux/Windows), fix `diagnostics.rs` & `display.rs` (`$PATH`/`LOCALBASE` lookup instead of hardcoded `/usr/local/...`; include `da*` SCSI/SAS/USB disks), and add real FreeBSD `recording_active` / X11-Wayland clipboard / `vt(4)` console probes where genuinely observable.

### WP-C2.2 (S²) — Linux Non-Systemd / Minimal-Distro Parity, Dual-Stack IPv6, & CLI Flag Consistency
1. Empirically probe `alpine-x64` (BusyBox/OpenRC), `void-x64` (runit), `bluefin-x64`, `nixos-x64`, and `guix-x64` read-only to verify actual tool paths and behavior.
2. Fix Linux adapter divergences in `crates/s2-adapter-linux/`:
   - WoL broadcast detection without requiring GNU `ip -o` (read `/proc` / `if-addrs` natively or handle BusyBox `ip` cleanly — verify on `alpine-x64`!).
   - Non-systemd `suspend`: detect real power tools (`loginctl`, `zzz`, `pm-suspend`, `/sys/power/state`) instead of assuming Void's `zzz`, and never report `"applied"` on `NotFound`!
   - OpenRC/runit timezone (`/etc/localtime` fallback) & `ntpd` sync parity; `elogind` `loginctl` `session_lock` / `power_inhibitors`.
   - Inject `desktop::display_child_env()` consistently into `audio/devices.rs`, `audio.rs`, and `clipboard.rs`; fix `sysfs::tool()` to check `$PATH`, `/usr/local/bin`, and Guix `/run/current-system/profile/bin`; detect `s6` and `/usr/sbin/rc-service`; derive `caller_user` from UID when `USER`/`LOGNAME` are unset; report honest coverage on `InitSystem::Unknown` instead of silent empty `Vec`.
   - Reconnect `LinuxEventHub` cleanly if `pactl subscribe` exits.
3. Fix `s2-fleet` IPv6-only mDNS (`advertise.rs`) & airgapped multi-NIC fallback, plus `s2 launch` Unix `setsid` detach + `$BROWSER` fallback.
4. Normalize `s2-cli` flag consistency (`--json` on parse errors/`install`/`uninstall`/`logs`, `--version --json`, case-insensitive subcommands, `--help` with flags, `--log-dir=`/`--history=` forms, and align `s2-adapter-windows/src/lib.rs` doc comments honestly).
