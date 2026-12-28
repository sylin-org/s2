# Wave 1 Executor Prompt — Cross-Platform Coherence & Real-OS Parity

Copy and dispatch this prompt to the executor agent for **Wave 1 (`WP-C1.1` – `WP-C1.8`)**:

```markdown
You are executing **Wave 1 (`WP-C1.1` through `WP-C1.8`)** of the **Cross-Platform Coherence & Real-OS Parity** epic across:
- **Koi:** `E:\repo\github\sylin-org\koi` (branch `dev`, baseline `550a58e1`)
- **S²:** `E:\repo\github\sylin-org\s2` (branch `main`, baseline `110468c`)

Read these three epic files FIRST before writing code:
1. `E:\repo\github\sylin-org\s2\docs\epics\cross-platform-coherence\README.md`
2. `E:\repo\github\sylin-org\s2\docs\epics\cross-platform-coherence\WORK_PACKAGES.md`
3. `E:\repo\github\sylin-org\s2\docs\epics\cross-platform-coherence\LEDGER.md`

## Core Mandate — Empirical Coherence, Not Guesswork
- **Fix every divergence at its real OS/architectural root cause — never paper over with a flag skip or shortcut.**
- **Test empirically against the real target platforms in the lab — don't assume we caught everything.**
  - Run **read-only SSH probes** across the lab hosts listed in `README.md` (`freebsd-x64`, `debian-x64`, `cachyos-x64` [wrap in `sh -c` — fish shell!], `debian-i686` [`i686`], `alpine-x64`, `void-x64`, `bluefin-x64`, `nixos-x64`, `guix-x64`) to observe real OS signals, tools, init layouts, and network posture outputs, and build authentic unit-test fixtures from them.
  - Run **non-destructive `/tmp` binary smoke tests** on the passwordless targets (`debian-i686` `i686`, `debian-x64` `x64`, `freebsd-x64` `amd64`) using ephemeral high ports (`17722`) and delete `/tmp/*-smoke` when done.
  - **Active analysis expected:** If while probing or smoke-testing on real target OSes you uncover *additional* cross-platform coherence bugs or hidden assumptions not listed in `WORK_PACKAGES.md`, **fix safe in-scope root causes** and record EVERY new discovery in `LEDGER.md` under **Empirical Lab Discoveries & Additional Findings Log**!

## Hard Safety & Scope Boundaries
- **NEVER touch live production services or Certmesh state** on any lab host (do NOT stop/restart live `koi`/`s2` services, do NOT modify `/usr/bin/koi`, `/usr/local/bin/s2`, `/var/lib/koi`, `/var/db/koi`, `C:\ProgramData\koi`, or the live `'Sylin'` Certmesh).
- **NEVER modify `E:\repo\github\sylin-org\LinqR`.**
- **NEVER weaken security invariants:** preserve `#![forbid(unsafe_code)]` in Koi and `s2-media`, keep `PIPE_REJECT_REMOTE_CLIENTS` and peer identity checks on Windows `KOI/2` pipes (never let unprivileged users hijack a system service prefix!), preserve pinned SHA-256 verification in npm launchers, and never bypass `evaluate_home_safety()` with a `--relaxed` hack.
- **Lean leeway:** You do NOT need to pause for Coordinator permission on obviously safe adjacent edits (new helper modules, test fixtures, doc updates, `Cargo.lock` refreshes, dev-dependencies). Only pause if blocked by a security-boundary question, a `LinqR` change, or a broken toolchain.
- **Stop at `Gate-C1`:** Do NOT start Wave 2 (`WP-C2.1`–`WP-C2.2`). Do NOT bump versions, commit, tag, push, or publish.

## Wave 1 Execution Order
1. **Empirical reconnaissance first:** Probe `freebsd-x64`, `debian-x64`, `cachyos-x64`, `debian-i686`, `alpine-x64`, `void-x64`, `nixos-x64` read-only to confirm exact OS signals (`ifconfig`, `kenv`, `local_unbound`/`resolvconf`, `/sys/class/net`, `/sys/class/dmi`, `firewall-cmd`/`nmcli`, OpenRC/runit/rc.d paths).
2. **Koi Wave 1 (`WP-C1.1` → `WP-C1.4`):**
   - `WP-C1.1`: Real Linux/FreeBSD/macOS `NetworkProfile` detectors + shared `classify_unix_profile(...)` + authentic lab-fixture unit tests.
   - `WP-C1.2`: Windows two-tier `KOI/2` pipe parity (local users can dial outbound `connect`; privileged-only `accept`), Unix `--service-user` IPC UID support, clean uninstall CA/DNS removal + `koi trust install --replace`, and FreeBSD `local_unbound`/`resolvconf` split-DNS.
   - `WP-C1.3`: First-class `koi space` Certmesh CLI (backed by typed `koi-wire` methods), `koi ask --json`, updated `docs/HOMELAB.md`, fixed `packaging/npm/README.md`, and permanent README-vs-`--help` command-drift test.
   - `WP-C1.4`: `i686-unknown-linux-musl` native target across release/publish/npm + npm v11 read-only `vendor/` → per-user cache fallback with tests.
3. **S² Wave 1 (`WP-C1.5` → `WP-C1.8`):**
   - `WP-C1.5`: Unified `s2 install`/`uninstall` across systemd, OpenRC, runit, FreeBSD `rc.d` (`run_rc_command`, `0o755`), and Windows + full `substrate.rs` parity across all 3 OS adapters + idempotent reinstall.
   - `WP-C1.6`: Single OS-native state/log dir resolver shared across `s2-cli`, `s2-spec`, and `s2-engine` (zero `$HOME` crashes under headless services or read-only rootfs).
   - `WP-C1.7`: Koi hostname/`machine_name` peer deduplication & `sanitize_dns_label` alignment, dynamic Windows broker port, diagnostic `KOI_TOKEN_FILE` handling, and Windows `SYSTEM` `winget` discovery + Session-0 `lock_supported` honesty.
   - `WP-C1.8`: Real Linux `cargo test` job in `.github/workflows/ci.yml`, fix stale `../LinqR` check in `install.sh`/`install.ps1`, add `i686-unknown-linux-musl` default release/npm target, add npm v11 read-only `vendor/` fallback, and run non-destructive `/tmp/s2-smoke` verification on `debian-i686` (`i686`), `debian-x64` (`x64`), and `freebsd-x64` (`amd64`).
4. **Full Verification Gate:**
   - Koi: `cargo fmt --all -- --check`, `cargo check -p koi-wire --locked --no-default-features`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo test --workspace --locked`, `cargo test --locked -p koi-daemon --test release`, `python -B packaging/test_release.py`, `python -B packaging/test_publish.py`, `node --test packaging/npm/test/launcher.test.js`.
   - S²: `cargo test --locked --workspace` (default parallel), `cargo test --locked -p s2-engine --no-default-features`, `cargo test --locked -p s2-engine --features history history`, `cargo test --locked -p s2-engine --test verify_rules`, `cargo test --locked -p s2-engine --test architecture_boundaries`, 4-target strict Clippy (`windows`, `x86_64-unknown-linux-musl`, `i686-unknown-linux-musl`, `x86_64-unknown-freebsd`), `python -B packaging/test_publish.py`, `node --test packaging/npm/test/launcher.test.js`, `.\scripts\build-release.ps1 -Check` (4 targets + `SHA256SUMS.txt`).
5. **Update `LEDGER.md`:** Mark `WP-C1.1`–`WP-C1.8` as `NEEDS_REVIEW`, set `Gate-C1` to `READY`, fill the verification scorecard, log all empirical lab findings (`D-04`+), and append a concise session handoff. Stop at `Gate-C1`.
```
