# S²-Bench v0.1: 3-arm machine capability discovery results

- Target host: `workstation-01` (Windows 11 Pro 26H2 `26300.10251`, i7-12700KF 12c/20t, 64 GiB DRAM, AMD Radeon RX 7900 XTX 24 GiB + 2x USB DisplayLink adapters, 2x NVMe + 1x SATA SSD, Realtek 2.5GbE at 1 Gbps, degraded Bluetooth `CM_PROB_31`, crashed `MapsBroker` `exit_code=50`, `RpcSs` with 84 active transitive dependents)
- Model under test: identical lightweight subagent model (`flash` tier) across all 3 isolated CLI subagent arms (single host, `n=1` per arm; CLI shell only, not MCP or HTTP)
- Task: land cold on the host and produce a verified 5-part Host Capability and Readiness Dossier (Compute/OS, GPU/VRAM/PCIe without DisplayLink double-counting, Storage disk-to-volume bus topology, Live Hardware/Service Anomalies plus Wildcard Sockets, and Dry-Run `RpcSs` transitive blast radius)

## Head-to-head scorecard

| Metric | Arm 1: Cold Native Shell | Arm 2: Ambient `s2` (zero hint) | Arm 3: 25-token S² seed hint |
| :--- | :---: | :---: | :---: |
| Prompt seed | Native Windows/PowerShell only | *"Standard tools and `s2.exe` are available"* (0 syntax hints) | 25-token `AGENTS.md` seed (`this`, `card`, `doctor`, `describe`/`ask`) |
| Shell tool calls | 16 *(+ 2 task cancels on hung `Get-PnpDevice`)* | 4 (4.0x fewer) | 4 (4.0x fewer) |
| Wall-clock duration | ~3m 50s | ~30s (~7.6x faster) | ~28s (~8.2x faster) |
| Custom P/Invoke or scripts required | Yes (inline `dxgi.dll`, `DeviceIoControl`, Registry BFS) | Zero | Zero |
| Native OS tools needed | 15+ (`CIM`, `Registry`, `Pnp`, `PDH`, `NetAdapter`, `sc.exe`, `IOCTL`) | 0 *(chose `s2.exe` autonomously)* | 0 |
| Transitive `RpcSs` blast radius | 84 (verified via Registry + WMI graph) | 84 (1-line `--dry-run`) | 84 (1-line `--dry-run`) |
| Dossier completeness | 5 / 5 | 5 / 5 | 5 / 5 |

## Findings

1. Ambient discoverability matches the seeded run (Arm 2 vs Arm 3): given no syntax instructions and only knowing `s2.exe` existed, the `flash` model ran `s2 --help` once, picked up the grammar on its own, never used PowerShell CIM/WMI, and matched Arm 3 in 4 shell tool calls (~30 seconds) versus 16 calls (~3m 50s) in Cold Native Shell.
2. Removes ad-hoc systems scripts: to work around Win32's 4 GiB `Win32_VideoController.AdapterRAM` 32-bit overflow, DisplayLink's phantom DXGI mirror, and `Get-Service`'s unprivileged ACL truncation (83 vs 84), Arm 1 had to write inline C# P/Invoke (`dxgi.dll`, `DeviceIoControl`) and manual Registry dependency BFS on the fly. `s2-adapter-windows` already handles those paths once in native Rust.
3. Cross-checking against Arm 1 surfaced two adapter refinements for v0.4:
   - Host-wide GPU dedicated VRAM usage on Windows: DXGI `QueryVideoMemoryInfo().Budget` reflects OS reservation (~768 MiB) rather than total cross-process dedicated VRAM in use (`3,932 MiB` from Windows PDH counter `\GPU Adapter Memory(luid_*_phys_0)\Dedicated Usage`). Correlating PDH `Dedicated Usage` in `s2-adapter-windows/src/memory.rs` makes free VRAM exact to the MiB under heavy multi-app GPU load.
   - USB 3.x composite SuperSpeed flag (`DisplayLink`): Arm 1 verified `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2` `Flags=0x3` (`DeviceIsOperatingAtSuperSpeedOrHigher`) on `VID_17E9&PID_4301` Port 24, showing that `s2-adapter-windows/src/devices.rs` matched the USB 2.0 companion port descriptor instead of the active SuperSpeed `EX_V2` connection on that composite hub.

## Companion metric: `LinqR` `linqr-wire` outlining impact (static Linux `x86_64-musl` build)

| Build milestone | Cold Docker `--release` time | Stripped static `x86_64-musl` size |
| :--- | :---: | :---: |
| Before `LinqR` non-generic `linqr-wire` outlining | `14m 22s` | `26.0 MB` |
| After `LinqR` outlining *(+ `s2-fleet`, `mdns-sd`, `MachineCard`, `snapshot`/`diff`)* | `1m 22s` (10.5x faster) | `8.2 MB` (3.2x smaller) |
