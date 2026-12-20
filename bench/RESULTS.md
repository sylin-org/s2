# S²-Bench v0.1: 3-Arm Machine Capability Discovery Results

**Target Host:** `leo-desktop-01` (Windows 11 Pro 26H2 `26300.10251`, i7-12700KF 12c/20t, 64 GiB DRAM, AMD Radeon RX 7900 XTX 24 GiB + 2× USB DisplayLink adapters, 2× NVMe + 1× SATA SSD, Realtek 2.5GbE @ 1 Gbps, degraded Bluetooth `CM_PROB_31`, crashed `MapsBroker` `exit_code=50`, `RpcSs` with 84 active transitive dependents)  
**Model Under Test:** Identical lightweight model (`flash`) across all 3 isolated subagent arms  
**Mission:** Land cold on the host and produce a verified 5-part **Host Capability & Readiness Dossier** (Compute/OS, GPU/VRAM/PCIe without DisplayLink double-counting, Storage disk-to-volume bus topology, Live Hardware/Service Anomalies + Wildcard Sockets, and Dry-Run `RpcSs` transitive blast radius).

---

## Head-to-Head Scorecard

| Metric | Arm 1: Cold Native Shell | Arm 2: Ambient `s2` (Zero Hint) | Arm 3: 25-Token S² Seed Hint |
| :--- | :---: | :---: | :---: |
| **Prompt Seed** | Native Windows/PowerShell only | *"Standard tools and `s2.exe` are available"* (0 syntax hints) | 25-token `AGENTS.md` seed (`this`, `card`, `doctor`, `describe`/`ask`) |
| **Shell Tool Calls** | **16** *(+ 2 task cancels on hung `Get-PnpDevice`)* | **4** (**4.0× fewer**) | **4** (**4.0× fewer**) |
| **Wall-Clock Duration** | **~3m 50s** | **~30s** (**~7.6× faster**) | **~28s** (**~8.2× faster**) |
| **Custom P/Invoke / Scripts Required** | Yes (inline `dxgi.dll`, `DeviceIoControl`, Registry BFS) | **Zero** | **Zero** |
| **Native OS Tools Needed** | 15+ (`CIM`, `Registry`, `Pnp`, `PDH`, `NetAdapter`, `sc.exe`, `IOCTL`) | **0** *(chose `s2.exe` 100% autonomously)* | **0** |
| **Transitive `RpcSs` Blast Radius** | **84** (verified via Registry + WMI graph) | **84** (1-line `--dry-run`) | **84** (1-line `--dry-run`) |
| **Dossier Completeness** | **5 / 5** | **5 / 5** | **5 / 5** |

---

## Key Takeaways

1. **Ambient Discoverability Works (`Arm 2 == Arm 3`):** Given *zero* syntax instructions—only knowing `s2.exe` exists—the `flash` model ran `s2 --help` once, self-taught the entire grammar, never touched PowerShell CIM/WMI, and matched the seeded Arm 3 in **4 shell tool calls (~30 seconds)** vs **16 heavy calls (~3m 50s)** for Cold Native Shell.
2. **Eliminates Fragile On-the-Fly Systems Programming:** To avoid Win32's 4 GiB `Win32_VideoController.AdapterRAM` 32-bit overflow, DisplayLink's phantom DXGI mirror, and `Get-Service`'s unprivileged ACL truncation (`83` vs `84`), Arm 1 had to author inline C# P/Invoke (`dxgi.dll`, `DeviceIoControl`) and manual Registry dependency BFS on the fly—exact complexity S² absorbs once inside `s2-adapter-windows`.
3. **Cross-Checking Against Arm 1 Surfaced Two Real Adapter Refinements (Recorded for v0.4):**
   - **Host-Wide GPU Dedicated VRAM Usage (Windows):** DXGI `QueryVideoMemoryInfo().Budget` reflects OS reservation (~768 MiB) rather than total cross-process dedicated VRAM in use (`3,932 MiB` reported by Windows PDH counter `\GPU Adapter Memory(luid_*_phys_0)\Dedicated Usage`). Correlating PDH `Dedicated Usage` in `s2-adapter-windows/src/memory.rs` will make free VRAM exact to the MiB even under heavy multi-app GPU load.
   - **USB 3.x Composite SuperSpeed Flag (`DisplayLink`):** Arm 1 verified `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2` `Flags=0x3` (`DeviceIsOperatingAtSuperSpeedOrHigher`) on `VID_17E9&PID_4301` Port 24—indicating `s2-adapter-windows/src/devices.rs` matched the USB 2.0 companion port descriptor instead of the active SuperSpeed `EX_V2` connection on that composite hub.

---

## Companion Bonus Metric: `LinqR` `linqr-wire` Outlining Impact (Static Linux `x86_64-musl` Build)

| Build Milestone | Cold Docker `--release` Time | Stripped Static `x86_64-musl` Size |
| :--- | :---: | :---: |
| Before `LinqR` non-generic `linqr-wire` outlining | `14m 22s` | `26.0 MB` |
| After `LinqR` outlining *(+ `s2-fleet`, `mdns-sd`, `MachineCard`, `snapshot`/`diff`)* | **`1m 22s` (10.5× faster)** | **`8.2 MB` (3.2× smaller)** |
