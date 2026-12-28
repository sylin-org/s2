# Epic: Cross-Platform Coherence & Real-OS Parity (Koi + S²)

- **Epic ID:** `cross-platform-coherence`
- **Repositories:**
  - Koi: `E:\repo\github\sylin-org\koi` (branch `dev`, baseline `550a58e1`, target release `2.3.0`)
  - S²: `E:\repo\github\sylin-org\s2` (branch `main`, baseline `110468c`, target release `0.4.2`)
- **Untouched:** `E:\repo\github\sylin-org\LinqR` (do not edit)
- **Status:** `COMPLETE` (`Gate-C1` & `Gate-C2` `PASSED`)

## Mission

Eliminate every hidden cross-platform stub, hardcoded `Unknown`/root-only/systemd-only shortcut, privilege/IPC mismatch, and packaging gap discovered during our clean published-package deployment and live `'Sylin'` Certmesh rollout across Windows 11, Linux (`x86_64` + `i686`), and FreeBSD 15.2.

## Core Engineering Laws

1. **Fix the real OS root cause — never paper over with a flag skip or workaround.**
2. **Empirically verify against the real target platforms — never assume.** Use the lab machines (`freebsd-x64`, `debian-x64`, `cachyos-x64`, `debian-i686` [`i686`], `alpine-x64`, `void-x64`, `bluefin-x64`, `nixos-x64`, `guix-x64`, and local Windows `windows-x64`) to observe real OS behavior, capture authentic test fixtures, run non-destructive `/tmp/` binary smoke tests on passwordless targets, and surface any additional coherence issues not yet in the list.
3. **Never touch live production mesh state or services.** Live `koi`/`s2` services, `/var/lib/koi`, `/var/db/koi`, `C:\ProgramData\koi`, and the `'Sylin'` Certmesh must remain untouched. Disposable tests use `/tmp/` binaries and ephemeral high ports (`17722`, etc.) and clean up after themselves.
4. **Preserve security invariants.** Keep `#![forbid(unsafe_code)]` in Koi and `s2-media`. Never weaken trust boundaries (`PIPE_REJECT_REMOTE_CLIENTS`, peer identity verification, caller-ring enforcement, pinned SHA-256 verification).
5. **Lean, low-bureaucracy execution.** You have leeway for obviously safe adjacent edits (helpers, test fixtures, doc updates, lockfile refreshes). Only stop early if a task requires touching `LinqR`, weakening a security boundary, or modifying live host services.

## Lab target matrix (role labels only)

Use the configured, pinned SSH alias for each role. These labels are illustrative.

| Role | OS / Arch | Init / Distro | Access / Safe Testing |
| --- | --- | --- | --- |
| `windows-x64` | Windows 11 `x64` | Windows Service / Scheduled Task | Local machine (non-elevated shell) |
| `debian-x64` | Linux `x64` | Debian 13 / systemd + Node | `sudo-nopw` — read-only probes + `/tmp` binary smoke |
| `cachyos-x64` | Linux `x64` | Arch (CachyOS) / systemd + Node + Cargo (**fish shell** — wrap in `sh -c`) | `sudo-nopw` — read-only probes + `/tmp` binary smoke |
| `debian-i686` | Linux **`i686`** | Debian 32-bit / systemd | `sudo-nopw` — real **`i686` binary smoke test**! |
| `freebsd-x64` | FreeBSD 15.2 `amd64` | `rc.d` + Cargo (`rustc 1.98`) | `doas-nopw` — read-only probes + `/tmp` binary smoke |
| `alpine-x64` | Linux `x64` | Alpine / OpenRC / BusyBox / musl | Read-only SSH probes (`no-nopw`) + `/tmp` user smoke |
| `void-x64` | Linux `x64` | Void / runit | Read-only SSH probes (`no-nopw`) + `/tmp` user smoke |
| `bluefin-x64` | Linux `x64` | Fedora Silverblue/OSTree | Read-only SSH probes (`no-nopw`) + `/tmp` user smoke |
| `nixos-x64` | Linux `x64` | NixOS / systemd | Read-only SSH probes (`no-nopw`) + `/tmp` user smoke |
| `guix-x64` | Linux `x64` | GNU Guix / Shepherd | Read-only SSH probes (`no-nopw`) |
| `ubuntu-x64`, `popos-x64`, `omarchy-x64` | Linux `x64` | Ubuntu / Pop!_OS / Arch-Omarchy | Read-only SSH probes (`no-nopw`) |

## Wave Structure

- **Wave 1 — Core Infrastructure, Trust, IPC, Daemon & Release Parity (`WP-C1.1` – `WP-C1.8`):**
  - Koi: real OS `NetworkProfile` detectors (Linux/FreeBSD/macOS), Windows two-tier `KOI/2` pipe parity + Unix `--service-user` IPC, clean uninstall + `koi trust install --replace` + FreeBSD split-DNS, `koi space` Certmesh CLI + `koi ask --json` + npm README drift guard, `i686-unknown-linux-musl` + npm v11 read-only `vendor/` fallback.
  - S²: `s2 install`/`uninstall` + `substrate.rs` parity across systemd/OpenRC/runit/FreeBSD `rc.d`/Windows, unified OS-native state/log resolver (never crashes without `$HOME`), Koi hostname/port/token fixes, Windows `SYSTEM` `winget` & Session-0 honesty, Linux CI test job + `install.sh`/`install.ps1` fix + `i686` release target + npm v11 fallback.
  - **Stop at `Gate-C1`** for Coordinator review.
- **Wave 2 — Deep OS Adapter & CLI Parity (`WP-C2.1` – `WP-C2.2`):**
  - FreeBSD `MediaAdapter` (`ffmpeg` + OSS + pure-Rust PNG), FreeBSD `DesktopAdapter`/clipboard/detached `substrate.restart`/`da*` disks/`$PATH`.
  - Linux non-systemd/Alpine BusyBox/OpenRC/runit/Guix fixes, `display_child_env()`, dual-stack IPv6 mDNS, and CLI `--json`/`--help`/`--version` consistency.
  - **Stop at `Gate-C2`** for final Coordinator sign-off and automated release (`Koi 2.3.0` + `S² 0.4.2`).
