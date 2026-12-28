# Execution Ledger — Cross-Platform Coherence & Real-OS Parity

- **Baselines:**
  - `koi` (`dev`): `550a58e1`
  - `s2` (`main`): `110468c`
  - `LinqR` (`dev`): `85858be` (**UNTOUCHED — DO NOT MODIFY**)
- **Current Gate:** **`COMPLETE`** — `Gate-C1` `PASSED`, `Gate-C2` `PASSED` (ready for `Koi 2.3.0` + `S²:Prelude 0.4.2` release)

---

## Work Package Status Board

| WP | Repo | Scope | Status | Verification Summary |
| --- | --- | --- | --- | --- |
| `WP-C1.1` | Koi | Real OS `NetworkProfile` detectors (Linux, FreeBSD, macOS) | `DONE` | 12 posture cases including the wired notebook. Nine live SSH probes before implementation. |
| `WP-C1.2` | Koi | Windows two-tier `KOI/2` pipe, Unix `--service-user`, uninstall CA/DNS cleanup, `--replace`, FreeBSD split-DNS | `DONE` | Windows/Unix IPC and scoped CA, DNS and doctor fixes. |
| `WP-C1.3` | Koi | `koi space` Certmesh CLI, `koi ask --json`, npm README drift test | `DONE` | Space operator CLI and typed client. npm CLI examples parsed. |
| `WP-C1.4` | Koi | `i686-unknown-linux-musl` target + npm v11 read-only `vendor/` fallback | `DONE` | Eight-target matrix. Built static i686 daemon and k8s locally. Installed on Debian i686. |
| `WP-C1.5` | S² | Unified `s2 install`/`uninstall` (systemd/OpenRC/runit/FreeBSD/Windows) + `substrate.rs` parity | `DONE` | Generated startup and supervisor detection. Verified repeated installs and live HTTP on native init systems. |
| `WP-C1.6` | S² | Unified OS-native state/log dir resolver (zero `$HOME` crashes) | `DONE` | Shared resolution, headless service startup and stderr fallback. Three live minimal environments passed. |
| `WP-C1.7` | S² | Koi hostname reconciliation, dynamic Windows broker port, `KOI_TOKEN_FILE` diagnostics, Windows `SYSTEM` honesty | `DONE` | Validated peer identity, advertised port, token permissions, Session 0 and winget handling in the workspace suite. |
| `WP-C1.8` | S² | Linux CI test job, `install.sh`/`install.ps1` fix, `i686` release target, npm v11 fallback, installed release checks | `DONE` | Linux CI, standalone installers, i686 release and pinned cache fallback. All four releases verified. |
| **`Gate-C1`** | Both | **Coordinator Audit (Wave 1)** | `PASSED` | Approved 2026-12-27. Zero `unsafe` in Koi; two-tier Windows pipe SDDL (`0x12019b` without `FILE_CREATE_PIPE_INSTANCE`), TOCTOU-checked Unix IPC, scoped CA checks, FreeBSD rollback, unified `directories.rs`. Approved `D-15` Public veto for Wave 2. |
| `WP-C2.1` | S² | FreeBSD deep adapter parity (`MediaAdapter`, `DesktopAdapter`, detached restart, `da*` disks, `$PATH`) | `DONE` | GPT-6 Codex, 2026-12-27. Shared Unix FFmpeg hoisted to opt-in `s2-media` (`ffmpeg` feature, zero `unsafe`, zero new deps); FreeBSD PNG decode, 12 VTs, `da*` disks, detached restart verified live. D-24, D-25, D-30. |
| `WP-C2.2` | S² (+ Koi `D-15`) | Linux non-systemd/Alpine/Void/NixOS/Guix parity, IPv6 mDNS, CLI flag consistency, plus Koi `D-15` Public veto | `DONE` | GPT-6 Codex, 2026-12-27. Koi explicit `Public` veto before pin lookup; Alpine/Void/Bluefin/NixOS/i686 live evidence; net −1,955 LOC in S². D-15, D-26–29, D-31. |
| **`Gate-C2`** | Both | **Coordinator Final Sign-Off (Wave 2)** | `PASSED` | Approved 2026-12-27. Zero new external deps in `s2-media`, zero `unsafe` in Koi & `s2-media`, `LinqR` untouched, all verification gates green. |

---

## Empirical Lab Discoveries & Additional Findings Log

*(Executor: log every new divergence, OS quirk, or surprise observed while probing or smoke-testing on `freebsd-x64`, `debian-i686`, `alpine-x64`, `void-x64`, `bluefin-x64`, `nixos-x64`, `guix-x64`, `cachyos-x64`, `debian-x64`, and `windows-x64`. Fix safe in-scope root causes and record any out-of-scope discoveries for Coordinator triage.)*

| ID | Host / OS | Discovery | Disposition |
| --- | --- | --- | --- |
| `D-01` | `freebsd-x64` (FreeBSD 15.2) | Verified `netstat -rn -f inet` (`default 192.0.2.1 UGS re0`), `ifconfig re0` (`media: Ethernet autoselect`), `kenv smbios.chassis.type` (`Desktop`). | Baseline fixture captured for `WP-C1.1` |
| `D-02` | `windows-x64` (Windows 11) | Verified `s2 fleet/debian-x64 host.card` fails `os error 5` against `SYSTEM` `\\.\pipe\koi-mesh-v1` and `auto-system-trust` fails `Another CA is recorded for this suffix` after wipe. | Captured for `WP-C1.2` |
| `D-03` | `cachyos-x64` (Arch / npm v11) | Verified `sudo npm i -g` skips `postinstall` unless `--allow-scripts=...`, causing non-root `EACCES` on `/usr/lib/node_modules/@sylin-org/*/vendor`. | Captured for `WP-C1.4` & `WP-C1.8` |
| D-04 | FreeBSD 15.2 | /etc/unbound links to /var/unbound. conf.d and resolvconf exist. local_unbound is inactive and no generated config exists. | Hosts fallback. Gate managed forwarding on port 53 and active resolver. |
| D-05 | Debian x64 | systemd runs alongside init.d, /etc/sv and runit directories. DMI chassis 4, wired type 1. | Prioritize the live manager. |
| D-06 | Debian i686 PAE | No Koi or S² units or binaries. DMI 10 notebook with wired and wireless interfaces, both wireless and phy80211 markers. | Native i686 build. Live Koi reports unknown as required without a private zone. |
| D-07 | CachyOS, Void, Guix, NixOS | NM profile zones can be empty. Disconnected adapters report --. | Require a real profile and explicit named zone or full wired evidence. |
| D-08 | Bluefin | ostree boot, active FedoraWorkstation zone, DMI 3. Shadowing user binary ahead of machine executable. | No implied zone trust. Check the actual running executable. |
| D-09 | Alpine and Void | OpenRC uses /sbin/rc-service and /sbin/rc-update. Void /var/service points at the live runsvdir, unprivileged status can fail on supervise/ok. | Native init selection and privileged health checks. |
| D-10 | NixOS and Guix | System tools under /run/current-system/sw or profile. Guix unprivileged herd tried a missing user socket. NixOS unit symlink came from a hand-authored imported module. | Generate s2.nix, activate declaratively. Do not edit store files. |
| D-11 | Fleet | Seven existing S² definitions without installer markers, including two pointing into global npm vendor trees. Linux root and user service locations can differ. | User superseded temporary smoke plan. Use installer-managed definitions, actual service ports and state. |
| D-12 | Packaging | Prior public versions did not ship i686 assets. | Pin i686 from the next verified release manifest. Never fabricate old checksums. |
| D-13 | Debian x64 | The first musl build requested a dynamic loader absent from a clean Debian system. | Added static linking and release checks for INTERP and NEEDED. Verified the corrected binary on Debian. |
| D-14 | Wired notebook | DMI type 10, Ethernet default route, no explicit private zone. The gateway matched a second trusted Debian host. | `koi space trust-network` changed `is_home_safe` from false to true across daemon restart while `profile` stayed unknown. No relaxed flag, firewall change or automatic enrollment. |
| D-15 | Onboarding policy | Wave 1 let a matching gateway pin override explicit Public. A different or unresolved gateway already failed closed once pinned. | Wave 2 implemented the approved Public veto before pin lookup. The matching gateway may still approve Unknown without reclassifying it. Koi regression tests cover both decisions. |
| D-16 | NixOS | Store-backed systemd units cannot be replaced safely in place. | Generated the module with the installer, retained the requested port rule and activated with `nixos-rebuild switch`. Reused the existing import and verified HTTP. |
| D-17 | Guix | Inline Koi package and Shepherd service. Reconfiguration initially hit upstream HTTP 504. | Restored configuration, used the installed Guix revision matching the active system, imported the reusable Koi package and restarted with Shepherd. `space status` passed. No S2 service was present. |
| D-18 | Windows | Stopping a PowerShell task could leave the server running. | Match the registered launcher, owner and child, pin its handle, stop on install/removal. Live uninstall and two starts verified a single managed child and HTTP 200 each time. |
| D-19 | Windows | The unmarked `S2Daemon` task is stopped but registered. Standard deletion was denied and automatic approval review rejected elevated deletion. | Administrator cleanup outstanding before next sign-in. The managed per-user task runs now. Existing SYSTEM Koi has not been replaced or live-tested with the new dual-pipe ACLs. |
| D-20 | FreeBSD | Empty HOME server started, but `host.card` returned HTTP 500 with PATH limited to /usr/bin and /bin. | Use the verified base `/sbin/sysctl` path. Rebuilt, reinstalled, checked rc.d syntax, restart, status and HTTP 200 with the original minimal environment. |
| D-21 | Additional lab aliases | Seven more x64 hosts had unmarked S2 units. Four also had unmarked Koi units using package-owned executables. One additional SSH alias timed out. | Re-applied each installed Debian package's `/usr/bin/koi install --machine --apply` and confirmed the running executable. Removed unused standalone Koi transfers on those hosts. |
| D-22 | Desktop variants | One local systemd override carried a single-seat wlroots opt-in. Bluefin's global timeout override belongs to the OS. | Carry a validated non-root UID:GID through Linux machine installation while retaining seat authorization. Leave the vendor timeout policy intact. |
| D-23 | Fleet and CI | Legacy fixtures expected mixed-case DNS labels and the restricted relay port. A Windows host timing test initially exceeded its bound during concurrent builds. | Assert canonical identity and the actual advertised port. Reran the unchanged timing check with the full workspace. |
| D-24 | FreeBSD media | Three playback-only OSS endpoints have DSP nodes. The installed desktop has X11 tooling but the service lacks a display environment, FFmpeg and clipboard readers. | Check input direction and descriptor evidence. Keep unavailable session and recording paths explicit. Resolve optional tools from `PATH` and `LOCALBASE`. |
| D-25 | FreeBSD console | `vidcontrol -i active` and `stty -f` returned the active VT and dimensions on modern `vt(4)`. A screen dump is a separate operation. | Expose inventory with `readable=false`. Keep screen data unavailable. |
| D-26 | OpenRC | The running `ntpd` coexisted with `adjtimex` status 16449 (UNSYNC). BusyBox exposed the broadcast in multiline `ip -4 addr show`. | The installed CLI now reports unsynced, previews `rc-service ntpd restart` and returns the live NIC broadcast. |
| D-27 | Session services | Alpine and Void expose elogind over login1. The installed CLI found one and two sessions respectively, returned zero and two inhibitor rows and selected `loginctl` for both lock and suspend previews. | Reuse typed `ListInhibitors` with its holder allowlist independent of PID 1. One-shot Linux CLI waits for the requested suspend delay and checks exit status. Servers retain cancellable delayed operations. |
| D-28 | Discovery | On a link with no IPv6 default route, another machine resolved the exact installed Alpine service address via IPv6 mDNS. A direct request to the non-loopback listener under `local_only` returned HTTP 403. | Preserve bind family, Koi selection and link exclusions. Restored the normal OpenRC configuration with `s2 install` and verified one process and healthy loopback HTTP. |
| D-29 | PipeWire | On an idle Bluefin desktop a real `pipewire-pulse` service restart terminated the watch's `pactl` child. | The same event watch acquired a new listener and released it when the watch ended. Audio and clipboard commands already pass through the shared session environment helpers. |
| D-30 | FreeBSD installed checks | The installed desktop icon decoded from 44×48 to a 32×35 PNG frame without FFmpeg. Inventory showed 12 VTs with one active 80×30 terminal, no readable screens, no recording endpoint and four diagnostics with a minimal path. | Unprivileged restart returned an adapter error. Elevated restart changed the supervisor PID after the invoking CLI exited and restored HTTP. |
| D-31 | Installation verification | A stale Bluefin per-user binary shadowed the managed CLI. Debian i686 had `wget` but no `curl`, triggering the deployment health check rollback. | Pointed the existing user entry at the machine CLI. Verified rollback and SHA-256 on Debian, then re-applied with the native HTTP client. Preserved loopback-only, read-only service flags. |

---

## Verification Scorecard

### Wave 1

| Suite | Result |
| --- | --- |
| Koi workspace tests (`cargo test --workspace --locked`) | 406 passed, 2 ignored, 0 failed |
| Koi strict Clippy + `fmt` + `koi-wire --no-default-features` | All 3 passed |
| Koi packaging (`test_release`, `test_publish`, `release.rs`, npm `launcher.test.js`) | 10 release + 9 publish + 2 Rust release + 8 npm passed |
| S² workspace tests (default parallel, zero `--test-threads=1`) | Windows 722 passed, 1 ignored, 0 failed in each of default parallel and single-threaded. Native Linux 628 passed, 0 ignored, 0 failed. |
| S² minimal engine / history / `verify_rules` / `architecture_boundaries` | 129 minimal, 9 history (158 filtered), 5 verify_rules, 9 architecture passed. |
| S² 4-target strict Clippy (Windows, Linux x64 musl, Linux i686 musl, FreeBSD) | 4/4 passed with warnings denied. |
| S² packaging (`test_publish`, npm `launcher.test.js`, `build-release.ps1 -Check` 4 targets) | 10 publish + 4 npm passed. Four local releases built with -Check. Recomputed 4/4 SHA-256 hashes. |
| Installed release smoke checks (user superseded temporary copies) | 3/3 passed on Debian i686, Debian x64 and FreeBSD amd64. Version, host.card, doctor, restart support, minimal environment HTTP on 17722 and managed HTTP on 7722. Stopped each extra listener. |

---

### Wave 2 · 2026-12-27

| Suite | Result |
| --- | --- |
| Koi locked workspace | 406 passed, 2 ignored, 0 failed. Includes Public with matching pin and Unknown with matching, changed or unresolved gateway. |
| Koi formatting, minimal `koi-wire`, strict workspace Clippy | 3/3 passed |
| Koi packaging | 2 Rust release, 10 Python release, 9 Python publish, 8 npm passed |
| S² Windows workspace | Default parallel locked and single-threaded each 722 passed, 1 ignored (SYSTEM Koi pipe), 0 failed |
| S² native Linux workspace | 628 passed, 0 ignored, 0 failed |
| S² locked targeted suites | 129 minimal engine, 9 history (158 filtered), 5 `verify_rules`, 9 `architecture_boundaries` passed |
| S² strict Clippy | 4/4 passed. Host workspace all targets, Linux musl x64 and i686, FreeBSD x64 with warnings denied |
| S² packaging and builds | 10 Python publish, 4 npm passed. `build-release.ps1 -Check` passed. 4/4 SHA-256 hashes independently verified. |
| Live S² | 6/6 managed installs verified by executable hash, one running process, HTTP host card and two parsed JSON log records. Alpine, Void, Bluefin, NixOS, FreeBSD and Debian i686. Guix inspected read-only. |

## Session Handoffs

*(Append concise handoff notes per wave below.)*

### 2026-12-27 · GPT-6 Codex · Wave 1

All eight packages await review. Verification counts above are per suite and overlap. Koi ignored the opt-in Docker and fixture regeneration tests. Windows S² ignored the SYSTEM pipe integration test. No warnings in strict gates. No version changes, commits, pushes or publication. Wave 2 remains blocked.

The operator authorized live migrations in place of scratch copies. Used verified local artifacts and native installers. Koi ran under managed definitions on 16 reachable SSH hosts, including the packaged Guix service. S² returned HTTP 200 under managed definitions on all 15 with S², plus the Windows user task. The new i686 install uses read-only loopback. Existing machine binds and mesh policy were preserved. Replaced the manual Wayland override with installer input and confirmed its effective value after restart. Removed the two products' old global npm installations where they conflicted with standalone deployment. Kept package-managed Koi installations on their own installer path. Installed versions vary by host.

Review limits include the unreachable alias, Windows legacy task and SYSTEM service, macOS hardware, active FreeBSD local_unbound and live CA replacement. The notebook gateway approval persists locally. No mesh reset was required. Adjacent changes include the Guix package, NixOS module generator, single-seat installer setting, Windows child shutdown, FreeBSD base sysctl lookup, static linker verification, package tests and operator guides.

### 2026-12-27 · GPT-6 Codex · Wave 2

- Both packages await review. Koi checks explicit Public before gateway approval. Confirmed the installed notebook still reports Unknown and safe on its pinned gateway. The Public veto was covered by the regression suite without changing lab firewall zones.
- Moved the Unix FFmpeg backend into opt-in `s2-media`, reused existing workspace dependencies, wired FreeBSD OSS, display, clipboard, VT inventory and restart, and updated the adapter notes. Actual hardware provided no input device or FFmpeg and the service had no graphical session. Verified these availability boundaries. Positive OSS input, external encoders and graphical clipboard/capture remain unexercised live.
- Linux uses native provider evidence for power, sessions, clocks, init, tools and identity. Verified real PipeWire reconnection and release. Lock, suspend and clock changes were previews. CLI parsing, JSON, help and log checks passed. A live launch reused the running console. Automatic execution policy blocked a separate stop/launch/terminate rehearsal. Verified IPv6 publication using the managed installer instead. Detached Unix launch across logout and multi-NIC isolation were not exercised live.
- Used the existing lab services under the user's live-test authorization. No parallel installations or generated lab payloads. Restored the original listener after IPv6 checks. Rebuilt the full release gate after an in-flight build saw mixed adapter/CLI revisions. No LinqR edits, version changes, commits, tags, pushes or publication. Stopped at `Gate-C2`.
