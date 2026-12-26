---
name: Setup compatibility report
about: Report an S² read-only host audit on a Linux distro, compositor, FreeBSD setup, or new OS
title: "[Setup] <OS / distro / compositor>"
labels: ["adapter", "compatibility"]
---

## Host profile (sanitized)

- OS / Distro: `<e.g. Alpine 3.24 / NixOS 26.11 / FreeBSD 15.2 / macOS 15.3>`
- Kernel and Arch: `<e.g. Linux 6.12 x86_64 / FreeBSD 15.2 amd64>`
- Init / Storage / GPU: `<e.g. OpenRC / ZFS / AMD RX 7800 XT>`
- Display and Audio stack: `<e.g. Sway (Wayland) + PipeWire / Headless>`
- Build target: `<e.g. x86_64-unknown-linux-musl (static)>`

## Audit scorecard

See `docs/adapters/ADAPTER_PLAYBOOK.md` (Phase 1) for the read-only command list.

| Area | Status | Notes / Backend |
| :--- | :---: | :--- |
| Core (`this`, `doctor`, `memory`, `storage`, `devices`, `services`, `sockets`, `packages`, `setup`) | PASS / DEGRADED / FAIL | |
| Controls (`clock`, `appearance`, `audio`, `clipboard`, `display.monitors`, `console`, `system.name`) | PASS / DEGRADED / N/A | |
| Binary wire (`cbor`, `protobuf`, `as proto`) | PASS / DEGRADED / FAIL | |
| Live streams (`events`, `metrics`, `audio.spectrum`, `screen.preview`, `mjpeg`, `mp4`) | PASS / DEGRADED / N/A | |
| Daemon / bare-SSH env discovery and `local`-only policy | PASS / DEGRADED / N/A | |

## Findings and bucket classification

Classify each discrepancy into one of the four buckets from `docs/adapters/ADAPTER_PLAYBOOK.md` (Phase 2):
1. Missing sub-adapter
2. OS lie or double-count
3. Privilege or protocol boundary
4. Honest hardware absence (expected pass)

Sanitize all personal hostnames, usernames, home paths, serial numbers, and LAN IPs before submitting.
