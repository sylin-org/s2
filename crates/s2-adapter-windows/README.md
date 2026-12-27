# `s2-adapter-windows`

Native Windows OS adapter for [S² (Semantic Substrate)](https://github.com/sylin-org/s2).

## Native Providers

- **Compute & Hardware:** Win32 system info, DXGI GPU & VRAM telemetry, SetupAPI / CfgMgr32 PCIe & USB topology.
- **Services & Processes:** Service Control Manager (SCM), process working sets, and Scheduled Tasks.
- **Network & Power:** IP Helper interfaces/sockets, Wake-on-LAN NICs, battery and power status.
- **Media & Desktop:** WASAPI playback/recording devices, display enumeration, and clipboard/session state.

All providers report explicit coverage and capability gaps (`s2 capability.inventory`) rather than silently fabricating data.

## Links

- [S² Repository & Quickstart](https://github.com/sylin-org/s2#readme)
- [Windows Adapter Notes](https://github.com/sylin-org/s2/blob/main/docs/adapters/windows.md)
- [Adapter Playbook](https://github.com/sylin-org/s2/blob/main/docs/adapters/ADAPTER_PLAYBOOK.md)
- License: Dual-licensed under MIT OR Apache-2.0
