# Windows adapter lessons and capability decisions (`s2-adapter-windows`)

The [provider modules](../../crates/s2-adapter-windows/src/) implement the [context traits](../../crates/s2-engine/src/adapter/platform/). Keep Win32 calls behind the adapter’s safe wrappers. See [live tests](../../crates/s2-adapter-windows/src/tests.rs) for the native checks and [s2-media](../../crates/s2-media/src/) for shared encoding.

The observations below record specific configurations. Use the [resource manifest](../namespaces/MANIFEST.md) to find the current address and [the playbook](ADAPTER_PLAYBOOK.md) to reproduce a finding.

- Adapter ID: `windows/win32+dxgi+scm`
- Verified hardware target: `workstation-01` (Windows 11 Pro 26H2, AMD Radeon RX 7900 XTX 24 GiB VRAM, DisplayLink WDDM Indirect Display USB adapter, Realtek Gaming 2.5GbE Family Controller, SATA AHCI and NVMe storage)
- Execution approach: direct Win32, DXGI 1.4, WDK `NtQuerySystemInformation`, SetupAPI/CfgMgr32, IP Helper, and Win32 SCM FFI via `windows-rs`, with no PowerShell, WMIC, or `cmd.exe` subprocesses.

## Capability handle map

Declared cold (no hardware probing) in `crates/s2-adapter-windows/src/identity.rs`:

| Capability handle | Advertising status | Subsystem / scope |
| :--- | :--- | :--- |
| `dxgi_vram` | Advertised (`identity.rs`) | DXGI 1.4 hardware GPU enumeration, DisplayLink mirror suppression, budget fallback VRAM headroom (`memory.rs`) |
| `pdh_gpu_memory` | Advertised (`identity.rs`) | Win32 PDH `\GPU Adapter Memory(*)\Dedicated Usage` and `\Shared Usage` cross-process VRAM/shared accounting keyed by `AdapterLuid` (`memory.rs`) |
| `setupapi_cfgmgr32` | Advertised (`identity.rs`) | Present PnP device tree, PCI display count cross-check, `HDC` AHCI controllers, PCIe/USB (`EX_V2` SuperSpeed)/NIC link physics (`devices.rs`) |
| `win32_scm` | Advertised (`identity.rs`) | Win32 Service Control Manager enumeration, O(1) lookup, reverse-BFS blast radius fallback, dry-run and convergence verbs (`services.rs`) |
| `win32_scm_notify` | Advertised (`identity.rs`) | Alertable `NotifyServiceStatusChangeW` + `SleepEx` event-driven service watch (`services.rs`) |
| `iphelper_sockets` | Advertised (`identity.rs`) | IP Helper TCP/UDP IPv4/IPv6 table enumeration and network byte-order decoding (`sockets.rs`) |
| `ntfs_vss` | Advertised (`identity.rs`) | NTFS/ReFS fixed-volume VSS capability facet synthesis (`storage.rs` + `s2-spec`) |
| `nt_process_info` | Advertised (`identity.rs`) | Unprivileged `NtQuerySystemInformation(SystemProcessInformation)` process and `svchost.exe` memory inspection (`processes.rs`) |
| `win32_host` | Tracked ledger handle | Registry build-aware Windows 11 normalization and cached `GetSystemTimes` CPU sampler (`host.rs`) |
| `shell_native_linq` | Cross-OS northbound contract (`s2-engine`) | Unquoted path targets (`fleet/all`) and keyword connectors (`then`, `also`) immune to PowerShell splatting and 5.1 comma stripping |
| `dxgi_capture_60hz` | Tracked capability (`system.display.capture`) | Persistent DXGI Desktop Duplication + on-GPU `VideoProcessorBlt` + WIC encoders (`display.rs`) |
| `win32_media_foundation` | Tracked capability (media pipelines) | Inbox Media Foundation H.264/AAC MFTs (including AMD AMF hardware MFT quirks) + WIC decode (`media.rs`) |
| `win32_push_events` | Tracked capability (`system.events`) | Native COM `IMMNotificationClient` + kernel `RegNotifyChangeKeyValue` push bus (`events.rs`, `audio.rs`) |
| `KOI/2` | [Member calls](../../crates/s2-fleet/src/member.rs) | SYSTEM pipe identity checks and limited local broker access for standard users. |

## Recorded lessons

### 1. DisplayLink WDDM Indirect Display phantom `IDXGIAdapter1` mirror

- OS quirk / trap: WDDM Indirect Display Drivers (such as DisplayLink USB display adapters) register a synthetic `IDXGIAdapter1` with its own distinct `AdapterLuid` that mirrors the primary physical PCI GPU's `VendorId`, `DeviceId`, `Description`, and `DedicatedVideoMemory`. Simple `AdapterLuid` deduplication does not catch it.
- Observed live symptom: on `workstation-01` (one 24 GiB AMD Radeon RX 7900 XTX plus a DisplayLink dock), `IDXGIFactory1::EnumAdapters1` emitted two hardware GPU entries, doubling reported host VRAM from 24 GiB to 48 GiB and duplicating `gpu-0` / `gpu-1` across `s2 memory.inventory` and `s2 device.inventory`.
- Adapter decision: keep `AdapterLuid` deduplication and cross-reference `SetupDiGetClassDevsW(GUID_DEVCLASS_DISPLAY, DIGCF_PRESENT)` filtered to `PCI\` instance IDs (`count_present_pci_display_adapters`). Cap emitted DXGI entries per `VEN_XXXX&DEV_YYYY` key to the count of present physical PCI Display devnodes, which drops WDDM Indirect Display mirrors while keeping every real card on multi-GPU hosts.
- Capability handle: `dxgi_vram` + `setupapi_cfgmgr32`
- Code and test anchor:
  - `crates/s2-adapter-windows/src/memory.rs`: `enumerate_dxgi_gpus`
  - `crates/s2-adapter-windows/src/devices.rs`: `count_present_pci_display_adapters`, `extract_pci_ven_dev`
  - `crates/s2-adapter-windows/src/tests.rs`: `live_memory_pools_dram_commit_and_dxgi`, `live_devices_and_gpu_exports`

### 2. DXGI `QueryVideoMemoryInfo().CurrentUsage` is per-process vs. system-wide `Budget`

- OS quirk / trap: `IDXGIAdapter3::QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, ...)` reports `CurrentUsage` strictly for the calling process (always `0` for `s2.exe`), whereas `Budget` reflects the WDDM video memory manager's system-wide available allocation budget remaining after other resident GPU workloads.
- Observed live symptom: reading `local.CurrentUsage` directly reported `0 MiB` VRAM used (100% free) even when desktop compositors, browsers, or local inference engines held gigabytes of VRAM on the RX 7900 XTX.
- Adapter decision: compute live headroom from the system-wide DXGI budget: `available_mb = local_budget_mb.min(dedicated_vram_mb).saturating_sub(local_used_mb)` and `used_mb = dedicated_vram_mb.saturating_sub(available_mb)` (with the same formula on `DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL` for `shared_gpu`). This maintains `used_mb + available_mb == total_mb` without privileged GPU performance counter providers.
- Capability handle: `dxgi_vram`
- Code and test anchor:
  - `crates/s2-adapter-windows/src/memory.rs`: `enumerate_dxgi_gpus`, `collect_memory_pools`
  - `crates/s2-adapter-windows/src/tests.rs`: `live_memory_pools_dram_commit_and_dxgi`

### 3. `OpenProcess(PROCESS_VM_READ)` fails on `LocalSystem`/`LocalService` `svchost.exe` under a standard token

- OS quirk / trap: under a standard non-elevated Windows user token, `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, ...)` followed by `GetProcessMemoryInfo` fails with `ERROR_ACCESS_DENIED` on privileged `LocalSystem`, `LocalService`, `NetworkService`, and protected (`lsass.exe`) processes.
- Observed live symptom: `s2 process.inventory` and service runtime enrichment (`s2 service[EventLog]`, `Dnscache`, `RpcSs`) reported `working_set_mb: 0` and `private_mb: 0` for core Windows `svchost.exe` host processes whenever `s2` ran without Administrator elevation.
- Adapter decision: switch both full process enumeration (`collect_processes`) and single-PID service enrichment (`pid_working_set_mb`) to `windows::Wdk::System::SystemInformation::NtQuerySystemInformation(SystemProcessInformation)`, which returns kernel-maintained `WorkingSetSize`, `PrivatePageCount`, `NumberOfThreads`, `ImageName`, and `InheritedFromUniqueProcessId` for all processes in one snapshot without opening per-process handles. Validate buffer alignment and bounds across `STATUS_INFO_LENGTH_MISMATCH` retries, use `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` only for optional `exe_path`, and keep Toolhelp32 + `OpenProcess` as a defensive fallback.
- Capability handle: `nt_process_info` *(advertised in `identity.rs`)*
- Code and test anchor:
  - `crates/s2-adapter-windows/src/processes.rs`: `for_each_nt_process`, `decode_nt_image_name`, `collect_processes`, `pid_working_set_mb`
  - `crates/s2-adapter-windows/src/tests.rs`: `live_privileged_service_eventlog_and_sata_parent_linkage`, `live_processes_contains_current_pid`

### 4. Protected system service DACLs (`RpcSs`) deny `EnumDependentServicesW` to standard callers

- OS quirk / trap: core system services such as `RpcSs` enforce hardened service DACLs that deny `SERVICE_ENUMERATE_DEPENDENTS` to standard non-admin tokens. `OpenServiceW` / `EnumDependentServicesW` fails even though `SC_MANAGER_ENUMERATE_SERVICE` and `SERVICE_QUERY_CONFIG` succeed on the dependent services themselves.
- Observed live symptom: running `s2 service/RpcSs plan stop` or `s2 service[RpcSs]` as a standard user returned `dependents_running: 0` and an empty `blast_radius`, hiding the impact of stopping RPC Endpoint / Subsystem services.
- Adapter decision: try `EnumDependentServicesW(SERVICE_ACTIVE)` first; when access is denied, build a live reverse dependency adjacency map from `EnumServicesStatusExW(SERVICE_WIN32, SERVICE_STATE_ALL)` and `QueryServiceConfigW(lpDependencies)` (`parse_multi_sz_dependencies`) across running services and run a breadth-first traversal (`bfs_running_dependents`). On `workstation-01`, this surfaced all 81 running transitive dependents of `RpcSs` under a standard token.
- Capability handle: `win32_scm`
- Code and test anchor:
  - `crates/s2-adapter-windows/src/services.rs`: `query_active_dependents_by_name`, `compute_running_dependents_from_scm`, `bfs_running_dependents`, `parse_multi_sz_dependencies`, `query_single_service_o1`, `enumerate_all_services`
  - `crates/s2-adapter-windows/src/tests.rs`: `live_service_verb_rpcss_stop_reports_blast_radius`, `live_service_dependencies_targets_rpcss`
  - `crates/s2-engine/src/tests.rs`: `services_having_dependencies_enable_disable_blast_radius_and_enriched_doctor`

### 5. Windows 11 reports `"Windows 10 Pro"` in Registry `ProductName`

- OS quirk / trap: for compatibility with legacy installers, Windows 11 leaves `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProductName` set to `"Windows 10 Pro"` (or `"Windows 10 Home"` / `"Enterprise"`) even on OS builds `>= 22000`.
- Observed live symptom: `s2 this` misreported `workstation-01` (Windows 11 Pro 26H2) as `"Windows 10 Pro 26H2"`.
- Adapter decision: read `CurrentBuildNumber` (falling back to `CurrentBuild`), `DisplayVersion`, and `UBR` alongside `ProductName`. Whenever `build_num >= 22_000` and `ProductName` contains `"Windows 10"`, rewrite the prefix once to `"Windows 11"`, append `DisplayVersion` if absent, and emit `kernel_build` as `<CurrentBuildNumber>.<UBR>`.
- Capability handle: `win32_host` *(bundled under `windows/win32+dxgi+scm`)*
- Code and test anchor:
  - `crates/s2-adapter-windows/src/host.rs`: `read_os_version_and_build`, `collect_host_facts`
  - `crates/s2-adapter-windows/src/tests.rs`: `live_host_facts_valid_and_cached_cpu`

### 6. SATA AHCI controllers live under SetupAPI class `HDC` and idle GPUs downclock PCIe Gen

- OS quirk / trap: two SetupAPI and PCIe behaviors interact in `devices.rs`:
  1. Windows registers SATA AHCI host controllers under SetupAPI class `HDC` (IDE ATA/ATAPI / AHCI controllers), not `SCSIAdapter`. Filtering only `DiskDrive` and `SCSIAdapter` drops the PCI AHCI controller devnode and breaks `CM_Get_Parent` linkage for SATA drives.
  2. Discrete GPUs dynamically downclock PCIe link generation at idle via ASPM (for example, `DEVPKEY_PCI_CURRENT_LINK_SPEED = Gen1` on a `Gen4` card) while keeping their full physical lane width (`DEVPKEY_PCI_CURRENT_LINK_WIDTH == MAX`, such as `x16`).
- Observed live symptom: SATA SSDs (such as the Samsung 860 EVO on `workstation-01`) appeared orphaned with `parent_id: null`, while the idle RX 7900 XTX in a full x16 slot triggered a false `DEVICE_LINK_FULL_SPEED` (`bus.bottlenecked: true`) warning in `s2 doctor`.
- Adapter decision:
  1. Include `"hdc"` in `is_interesting_setup_class` and `is_storage_setup_class`, exempt storage classes from duplicate-name throttling, and classify `PCI` `HDC` controllers as `(BusFamily::sata, PortForm::sata_bay)` so `resolve_parent_links` (`CM_Get_Parent`) always links SATA disks to their AHCI parent controller.
  2. In `read_pcie_link_info(..., is_gpu)`, flag narrower physical lane width (`cur_width < max_width`) as a PCIe slot bottleneck for all devices, while treating GPU-only Gen downclocking at full lane width as idle power saving (`speed_mbps = max_mbps`, detail `PCIe Gen<cur> x<w> (idle / max Gen<max> x<w>)`).
- Capability handle: `setupapi_cfgmgr32`
- Code and test anchor:
  - `crates/s2-adapter-windows/src/devices.rs`: `is_interesting_setup_class`, `is_storage_setup_class`, `map_bus_and_port`, `resolve_parent_links`, `read_pcie_link_info`
  - `crates/s2-adapter-windows/src/tests.rs`: `live_privileged_service_eventlog_and_sata_parent_linkage`, `live_devices_and_gpu_exports`

### 7. PowerShell `@lan` variable splatting and Windows PowerShell 5.1 trailing-comma stripping

- OS quirk / trap: Windows ships two PowerShell hosts (`powershell.exe` 5.1 and `pwsh` 7) with non-POSIX tokenization rules:
  1. Leading `@` tokens (such as `@lan`) are treated as variable splatting (`@lan` expands to empty `[]` or raises a parser error before the native binary runs).
  2. Windows `powershell.exe` 5.1 parses unquoted `,` as an array construction operator, stripping trailing commas and reordering tokens before constructing `argv`.
- Observed symptom: PowerShell interpreted a leading at sign as splatting and stripped some unquoted commas. Those argument changes could select the wrong target or break a batch.
- Adapter decision: give the parser unambiguous arguments across PowerShell, Command Prompt and Unix shells.
  - Use `this` for the local scope and `fleet/all` or `fleet/<target>` for peers.
  - Use keyword connectors (`then` for sequential causal batches, `also` for concurrent scatter-gather) instead of comma batch separators.
  - Use shell-safe word operators (`eq`, `ne`, `gt`, `ge`, `lt`, `le`, `in`, `contains`, `and`, `or`, `not`) alongside bare boolean fields (`bus.bottlenecked`).
- Capability handle: `shell_native_linq` *(northbound contract in `s2-engine`)*
- Code and test anchor:
  - `crates/s2-engine/src/linq_parser/mod.rs`: `parse_tokens`, `parse_command_str`, `BatchMode`
  - `crates/s2-engine/src/tests.rs`: `watch_stream_detects_changed_fields_and_mutate_then_watch_converges`, `where_precedence_parens_string_ops_in_null_and_json_roundtrip`

### 8. DXGI `Budget` vs. Win32 PDH `\GPU Adapter Memory(*)\Dedicated Usage`

- OS quirk / trap: while `IDXGIAdapter3::QueryVideoMemoryInfo().Budget` (Lesson #2) improves on per-process `CurrentUsage`, `Budget` is still a heuristic OS allocation ceiling (WDDM reserves a static slice of VRAM for desktop/system overhead and does not report exact cross-process committed GPU memory bytes). Host-wide GPU memory accounting on Windows 10/11 lives in the unprivileged WDDM performance counters `\GPU Adapter Memory(*)\Dedicated Usage` and `\GPU Adapter Memory(*)\Shared Usage`, whose instance names encode the adapter LUID with `HighPart` first and `LowPart` second: `luid_0x{HighPart:08x}_0x{LowPart:08x}_phys_0`.
- Observed live symptom: on `workstation-01` (24 GiB AMD Radeon RX 7900 XTX), DXGI `Budget` reported static WDDM budget headroom instead of the ~3.8 GiB dedicated VRAM and ~523 MiB shared system aperture held across desktop, browser, and GPU processes.
- Adapter decision: enable `Win32_System_Performance` (`PdhOpenQueryW`, `PdhAddEnglishCounterW`, `PdhCollectQueryData`, `PdhGetFormattedCounterArrayW`, `PdhCloseQuery` behind an RAII `OwnedPdhQuery` guard) and query both `\GPU Adapter Memory(*)\Dedicated Usage` and `\GPU Adapter Memory(*)\Shared Usage` in one `PdhCollectQueryData` sample (`query_pdh_gpu_memory_by_luid`). Parse `luid_0x{high}_0x{low}_phys_{n}` case-insensitively (`parse_pdh_gpu_luid_instance`) into `(luid.LowPart, luid.HighPart)` and join against each hardware `DxgiGpuInfo`. Use PDH `used_mb.min(total_mb)` plus `available_mb = total_mb.saturating_sub(used_mb)` when present (for dedicated VRAM when `pdh_ded_mb > 0`, and for shared aperture whenever the LUID entry exists), falling back to the DXGI `Budget` formula if PDH is unavailable or omits an adapter. Advertise `pdh_gpu_memory` alongside `dxgi_vram` in `identity.rs`.
- Capability handle: `pdh_gpu_memory` + `dxgi_vram`
- Code and test anchor:
  - `crates/s2-adapter-windows/Cargo.toml`: `Win32_System_Performance`
  - `crates/s2-adapter-windows/src/identity.rs`: `adapter_info` (`"pdh_gpu_memory"`)
  - `crates/s2-adapter-windows/src/memory.rs`: `OwnedPdhQuery`, `parse_pdh_gpu_luid_instance`, `query_pdh_gpu_memory_by_luid`, `collect_memory_pools`
  - `crates/s2-adapter-windows/src/tests.rs`: `parse_pdh_gpu_luid_instance`, `live_info_is_cold_and_valid`, `live_memory_pools_dram_commit_and_dxgi`

### 9. USB 3.x `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2` SuperSpeed flags and struct layout

- OS quirk / trap: on Windows xHCI (`usbhub3.sys`), the legacy `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX` (`USB_NODE_CONNECTION_INFORMATION_EX::Speed`) frequently caps reported `Speed` at `UsbHighSpeed (2)` even for peripherals negotiated at USB 3.0 SuperSpeed (5 Gbps) or USB 3.1/3.2 SuperSpeed+ (10 Gbps). The authoritative SuperSpeed status comes from `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2` (`#[repr(C, packed(1))]`, 16 bytes, `SupportedUsbProtocols.ul = 0x07` for `Usb110 | Usb200 | Usb300`) in `USB_NODE_CONNECTION_INFORMATION_EX_V2_FLAGS` (`usbioctl.h` bit order: bit 0 `0x01` = `DeviceIsOperatingAtSuperSpeedOrHigher`, bit 1 `0x02` = `DeviceIsSuperSpeedCapableOrHigher`, bit 2 `0x04` = `DeviceIsOperatingAtSuperSpeedPlusOrHigher`, bit 3 `0x08` = `DeviceIsSuperSpeedPlusCapableOrHigher`).
- Observed live symptom: on `workstation-01`, the DisplayLink USB 3.0 composite adapter (`VID_17E9&PID_4301`, `USB3.0 UHD HDMI Adapter` + `DisplayLink Audio`) on Port 24 negotiated SuperSpeed (`EX_V2` `Flags = 0x03`), yet `devices.rs` previously matched `conn.Speed == 2` without checking `EX_V2` bit 0 (`DeviceIsOperatingAtSuperSpeedOrHigher`), falsely flagging `mon-2`, `mon-3`, and `audio-9` as `USB 2.0 High-Speed (480 / 5000 Mbps)` (`bus.bottlenecked: true`) in `s2 doctor`.
- Adapter decision: extract a pure, unit-tested decoder `decode_usb_link_info(conn_speed, bcd_usb, is_hub, v2_flags)` in `devices.rs` that checks `EX_V2` operating flags (`0x04` SuperSpeed+ -> `10_000 Mbps`, `0x01` SuperSpeed -> `5_000 Mbps`) before falling back to legacy `conn_speed` (`0`/`1`/`2`), while still detecting bottlenecks when a SuperSpeed-capable device (`0x02` or `bcdUSB >= 0x0300`) runs with `operating_ss == false` (`480 / 5000 Mbps`, `bus.bottlenecked: true`).
- Capability handle: `setupapi_cfgmgr32`
- Code and test anchor:
  - `crates/s2-adapter-windows/src/devices.rs`: `decode_usb_link_info`, `collect_usb_link_speeds`
  - `crates/s2-adapter-windows/src/tests.rs`: `decode_usb_link_info_superspeed_v2_flags`, `live_devices_and_gpu_exports`

### 10. 60 Hz 4K display capture via DXGI Desktop Duplication and on-GPU `VideoProcessorBlt` downscaling

- OS quirk / trap: GDI `BitBlt` or full-resolution 4K CPU readback (`3840x2160x4 = 33.1 MiB/frame`) saturates PCIe bandwidth and CPU cores well below 30 Hz, and recreating DXGI Desktop Duplication or `IWICImagingFactory` per frame adds millisecond-scale COM overhead on every tick.
- Observed live symptom: on `workstation-01` (4K desktop, AMD Radeon RX 7900 XTX), a persistent DXGI session with on-GPU `ID3D11VideoContext::VideoProcessorBlt` (3840x2160 to 256x144 inside VRAM, `147 KiB` staging readback = `0.115 ms/iter`), zero-work static-frame reuse (`0.004 ms/iter` on `DXGI_ERROR_WAIT_TIMEOUT`), rebuild-only-on-`DXGI_ERROR_ACCESS_LOST`, and a thread-local `IWICImagingFactory` (`0.66 ms/frame` JPEG) reached 60.2 fps in CLI (`391.2 KB/s`) and 60.7 fps in a live browser `<canvas>` via `createImageBitmap` (`449.0 KB/s`) with 0% idle load when unsubscribed.
- Adapter decision: use a demand-activated `DisplayCaptureHub` backed by a persistent DXGI + D3D11 Video Processor session (with scoped RAII `timeBeginPeriod(1)` and a GDI fallback for session-0 and indirect displays), thread-local WIC encoders (`windows/wic-jpeg`, `windows/wic-png`), and a pure-Rust Sub-filtered RFC-1951 deflate PNG baseline (`rust/deflate-png`).
- Capability handle: `dxgi_capture_60hz` *(`system.display.capture`)*
- Code and test anchor:
  - `crates/s2-adapter-windows/src/display.rs`: `DxgiCaptureSession`, `encode_wic_jpeg`, `encode_wic_png`, `DisplayCaptureSession`
  - [Display capture hub](../../crates/s2-media/src/display/capture.rs) and [PNG encoders](../../crates/s2-media/src/display/png.rs)

### 11. Zero-install live H.264/AAC fMP4 streaming via inbox Windows Media Foundation MFTs

- OS quirk / trap: stock Windows workstations do not ship with `ffmpeg` on `PATH`, yet `watch display.capture + playback.samples as mp4` and browser MSE `<video>` streaming should work without extra installs using hardware-assisted encoding.
- Observed live symptom: on `workstation-01`, driving Windows Media Foundation's inbox H.264 and AAC MFTs (`MfH264Encoder`, `MfAacEncoder`) plus WIC image decoding (`windows/wic-decode`) into S²'s `#![forbid(unsafe_code)]` pure-Rust ISO BMFF `Fmp4Muxer` streamed live 640x360 video-only (`5.5 KB/s`) and muxed A+V (`windows/mf-h264+windows/mf-aac` at `53.6 KB/s`) into Chrome MSE `<video>` with no external binaries installed.
- Adapter decision: prefer inbox Media Foundation H.264/AAC MFTs and WIC decoding on Windows, reserving optional `ffmpeg` fallback only for MP3 (`audio/mpeg`), while keeping all muxing (`Fmp4Muxer`, `WavEncoder`) and `MediaPipelineHub` fan-out (cached `init_segment`, `force_keyframe` on late joiners) in pure Rust inside `s2-engine`.
- Capability handle: `win32_media_foundation` *(media pipelines)*
- Code and test anchor:
  - `crates/s2-adapter-windows/src/media.rs`: `MfH264Encoder`, `MfAacEncoder`, `decode_wic_image_file`
  - `crates/s2-media/src/fmp4.rs` and `crates/s2-media/src/pipeline/mod.rs`: `Fmp4Muxer`, `MediaPipelineHub`

### 12. Native COM push events (`IMMNotificationClient` and Registry) and WASAPI Bluetooth self-healing

- OS quirk / trap: polling audio endpoints misses hot-plug transitions and leaves active WASAPI loopback/capture sessions broken with `AUDCLNT_E_DEVICE_INVALIDATED` whenever a Bluetooth headset connects, disconnects, or Windows switches the default playback device.
- Observed live symptom: unplugging or switching default audio endpoints previously required restarting an active `playback.spectrum` or `audio as wav/mp4` stream.
- Adapter decision: register a native COM `IMMNotificationClient` (audio device add/remove/state/default changes) and kernel `RegNotifyChangeKeyValue` (Dark/Light theme changes) pushing into the unified `system.events` (`events`) bus, and catch `AUDCLNT_E_DEVICE_INVALIDATED` inside `AudioTapHub` to re-attach to the active default endpoint without dropping subscribers.
- Capability handle: `win32_push_events` *(`system.events`)*
- Code and test anchor:
  - `crates/s2-adapter-windows/src/events.rs`: `WindowsEventMonitor`, `IMMNotificationClient` bridge, `RegNotifyChangeKeyValue` watcher
  - `crates/s2-adapter-windows/src/audio.rs`: `AUDCLNT_E_DEVICE_INVALIDATED` re-attach handling

### 13. AMD AMF hardware MFT stale pre-encode `MF_MT_MPEG_SEQUENCE_HEADER` and NAL type 12 CBR filler bloat

- OS quirk / trap: activating AMD's hardware H.264 Media Foundation MFT (`windows/mf-h264-amf`) via `MFTEnumEx(MFT_ENUM_FLAG_HARDWARE)` and tuning `ICodecAPI` (`CODECAPI_AVLowLatencyMode`, `CODECAPI_AVEncMPVGOPSize`) exposes two hardware quirks:
  1. `GetOutputCurrentType(0)` exposes a stale pre-encode `MF_MT_MPEG_SEQUENCE_HEADER` (`28 B` SPS) that does not match the actual inline SPS (`31 B`) emitted on encoded IDR frames. Putting the stale SPS into fMP4 `moov/avcC` while stripping inline SPS/PPS from `mdat` causes both Chrome MSE and FFmpeg to fail decoding at MB `(0,0)`.
  2. AMD AMF pads every encoded frame with multi-kilobyte H.264 Filler Data NAL units (`nal_type == 12`, `0x0c 0xff ...`) to hit CBR bitrate targets, burning ~5x bandwidth on desktop scenes for no visual data.
- Observed live symptom: on `workstation-01` (AMD Radeon RX 7900 XTX), `GET /api/v1/s2?c=watch%20display.capture%20width=640%20hw=on%20bitrate=4M%20as%20mp4` returned `HTTP 200` (`windows/mf-h264-amf`), but Chrome MSE aborted with `Browser could not decode the H.264 MP4 stream` and `ffmpeg` failed with `error while decoding MB 0 0`. Raw Annex-B inspection showed the 28 B vs 31 B SPS mismatch plus `4.7-5.4 KiB` of `t=12` filler bytes per frame.
- Adapter decision:
  1. In `MfH264Encoder::populate_sps_pps()`, skip the pre-encode `MF_MT_MPEG_SEQUENCE_HEADER` shortcut for hardware MFTs (`self.inner.is_hw`) and extract the real inline SPS and PPS from bootstrap frame 0 after `ICodecAPI` configuration.
  2. Strip H.264 Filler Data (`nal_type == 12`) alongside `7..=9` in `s2_engine::fmp4::annex_b_to_avcc()`.
- Capability handle: `win32_media_foundation` *(hardware MFT `windows/mf-h264-amf`)*
- Code and test anchor:
  - `crates/s2-adapter-windows/src/media.rs`: `MfH264Encoder::populate_sps_pps`, `live_open_h264_encoder_with_options_auto_and_off`
  - `crates/s2-media/src/fmp4.rs`: `annex_b_to_avcc`

### 14. Koi member calls on Windows

S² uses `koi-wire` to reach a verified peer through local Koi. The [Windows pipe adapter](../../crates/s2-adapter-windows/src/koi_pipe.rs) checks the server identity before the `KOI/2` handshake.

If Windows denies a standard user access to the pipe before the handshake, the CLI can request supported reads through the elevated local S² service on `127.0.0.1:7722`. The service checks the target key again. A failed member handshake ends the request. See [Check a member route](../HOWTO.md#check-a-member-route).

Inbound registration uses a separate local pipe restricted to administrators and SYSTEM. A successful outbound call or pipe identity test alone cannot prove inbound operation. For an existing interactive task on an administrator account, an operator can select **Run with highest privileges** in Task Scheduler and restart the task. Keep the original account, action, triggers and access policy. This elevates the whole process. Recheck the run level after recreating the task. No Koi pipe ACL change is needed.

From another verified member, run `s2 fleet/all get cpu.usage` and check for one successful workstation entry and no duplicate LAN failure. When the verified local Koi member name differs from the OS name, S² uses that member name for its mDNS advertisement. With Koi disabled or no local membership proof, the card retains the OS identity. Receivers still authorize each request through their own policy and Koi membership checks.

### GPU readings and driver limits can have different quality

A live GPU returned a usable temperature while its reported maximum converted to just 11 °C under the [WDDM temperature contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmthk/ns-d3dkmthk-_d3dkmt_adapter_perfdatacaps). That would have marked an idle GPU critical. S² accepts WDDM upper limits from 30 through 160 °C as a plausibility check. This range is a probe validation rule, never a workload threshold. It does not guess an alternate unit or discard readings just because the current temperature exceeds a valid limit.

Check `thermal.readings where component=gpu` alongside `power.coverage where capability=thermal.gpu`. With no credible upper limit, the temperature remains visible and the coverage is partial. The regression test `gpu_limits_must_be_plausible_in_declared_units` exercises both a malformed limit and a genuine overshoot.

### Disabled devices and driver errors

Windows ConfigManager reports Code 22 for a disabled device. Keep this code and its reason visible in `s2 device.inventory where problem_code=22`, with binding `unbound` even when a driver package is installed. The driver health check still flags binding failures such as Code 31. On systems with multiple Bluetooth adapters, verify the active radio before making any configuration change. [Windows Bluetooth FAQ](https://learn.microsoft.com/en-us/windows-hardware/drivers/bluetooth/bluetooth-faq).
