# `s2-adapter-freebsd`

Native FreeBSD OS adapter for [S² (Semantic Substrate)](https://github.com/sylin-org/s2).

## Native Providers

- **Compute & Hardware:** `sysctl` CPU/memory telemetry, `pciconf` and `usbconfig` bus topology, and thermal/battery probes.
- **Storage:** Native ZFS pool/dataset health and GEOM block device discovery.
- **Services & Network:** `rc.d` service inventory/control, `sockstat` socket mapping, and `ifconfig` interface telemetry.
- **Media:** OSS mixer playback/recording endpoints (explicitly reporting unavailable probes rather than guessing).

All providers report explicit coverage and capability gaps (`s2 capability.inventory`).

## Links

- [S² Repository & Quickstart](https://github.com/sylin-org/s2#readme)
- [FreeBSD Adapter Notes](https://github.com/sylin-org/s2/blob/main/docs/adapters/freebsd.md)
- [Adapter Playbook](https://github.com/sylin-org/s2/blob/main/docs/adapters/ADAPTER_PLAYBOOK.md)
- License: Dual-licensed under MIT OR Apache-2.0
