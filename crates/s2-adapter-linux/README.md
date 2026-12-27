# `s2-adapter-linux`

Native Linux OS adapter for [S² (Semantic Substrate)](https://github.com/sylin-org/s2), supporting glibc and static musl builds across systemd, OpenRC, and runit distributions.

## Native Providers

- **Compute & Hardware:** Direct `procfs` and `sysfs` readers for CPU, memory, PCIe, USB, DRM GPUs, thermal sensors, and power supplies.
- **Storage & Network:** Block devices, mount points, network interfaces, routing tables, and listening sockets without shelling out unnecessarily.
- **Init Systems & Packages:** Native detection and service management across `systemd`, `OpenRC`, and `runit`, plus distro package inventory.
- **Media & Desktop:** PipeWire / PulseAudio / ALSA audio endpoints and Wayland/X11 session telemetry where available.

All providers report explicit coverage and capability gaps (`s2 capability.inventory`).

## Links

- [S² Repository & Quickstart](https://github.com/sylin-org/s2#readme)
- [Linux Adapter Notes](https://github.com/sylin-org/s2/blob/main/docs/adapters/linux.md)
- [Adapter Playbook](https://github.com/sylin-org/s2/blob/main/docs/adapters/ADAPTER_PLAYBOOK.md)
- License: Dual-licensed under MIT OR Apache-2.0
