# Windows Adapter Lessons Learned & Capability Decisions (`s2-adapter-windows`)

**Adapter ID:** `windows/win32+dxgi+scm`  
**Verified Silicon Target:** `leo-desktop-01` — Windows 11 Pro 26H2, AMD Radeon RX 7900 XTX (24 GiB VRAM), DisplayLink WDDM Indirect Display USB adapter, Realtek Gaming 2.5GbE Family Controller, SATA AHCI + NVMe storage.  
**Execution Principle:** Direct Win32, DXGI 1.4, WDK `NtQuerySystemInformation`, SetupAPI/CfgMgr32, IP Helper, and Win32 SCM FFI via `windows-rs` — **zero PowerShell, WMIC, or `cmd.exe` subprocess spawning**.

---

## Capability Handle Map

Declared cold (zero hardware probing) in `crates/s2-adapter-windows/src/identity.rs`:

| Capability Handle | Advertising Status | Subsystem / Scope |
| :--- | :--- | :--- |
| `dxgi_vram` | Advertised (`identity.rs`) | DXGI 1.4 hardware GPU enumeration, DisplayLink mirror suppression, budget-derived VRAM usage (`memory.rs`) |
| `setupapi_cfgmgr32` | Advertised (`identity.rs`) | Present PnP device tree, PCI display count cross-check, `HDC` AHCI controllers, PCIe/USB/NIC link physics (`devices.rs`) |
| `win32_scm` | Advertised (`identity.rs`) | Win32 Service Control Manager enumeration, O(1) lookup, reverse-BFS blast radius fallback, dry-run & convergence verbs (`services.rs`) |
| `win32_scm_notify` | Advertised (`identity.rs`) | Alertable `NotifyServiceStatusChangeW` + `SleepEx` event-driven service watch (`services.rs`) |
| `iphelper_sockets` | Advertised (`identity.rs`) | IP Helper TCP/UDP IPv4/IPv6 table enumeration and network byte-order decoding (`sockets.rs`) |
| `ntfs_vss` | Advertised (`identity.rs`) | NTFS/ReFS fixed-volume VSS capability facet synthesis (`storage.rs` + `s2-spec`) |
| `nt_process_info` | Ledger handle (bundled in adapter; planned Machine Card split) | Unprivileged `NtQuerySystemInformation(SystemProcessInformation)` process & `svchost.exe` memory inspection (`processes.rs`) |
| `win32_host` | Ledger handle (bundled in adapter; planned Machine Card split) | Registry build-aware Windows 11 normalization and cached `GetSystemTimes` CPU sampler (`host.rs`) |
| `shell_native_linq` | Cross-OS Northbound Contract (`s2-engine`) | Zero-quote path targets (`lan/all`) and keyword connectors (`then`, `also`) immune to PowerShell splatting & 5.1 comma stripping |

---

## Recorded Lessons

### 1. DisplayLink WDDM Indirect Display Phantom `IDXGIAdapter1` Mirror

- **OS Quirk / Trap:** WDDM Indirect Display Drivers (such as DisplayLink USB display adapters) register a synthetic `IDXGIAdapter1` that carries its own distinct `AdapterLuid` while mirroring the primary physical PCI GPU's `VendorId`, `DeviceId`, `Description`, and `DedicatedVideoMemory`. Simple `AdapterLuid` deduplication does not catch it.
- **Observed Live Symptom:** On `leo-desktop-01` (single 24 GiB AMD Radeon RX 7900 XTX + DisplayLink dock), `IDXGIFactory1::EnumAdapters1` emitted two hardware GPU entries, doubling reported host VRAM from **24 GiB → 48 GiB** and duplicating `gpu-0` / `gpu-1` across `s2 this memory` and `s2 this devices`.
- **Adapter Decision:** Keep `AdapterLuid` deduplication **and** cross-reference `SetupDiGetClassDevsW(GUID_DEVCLASS_DISPLAY, DIGCF_PRESENT)` filtered to `PCI\` instance IDs (`count_present_pci_display_adapters`). Cap emitted DXGI entries per `VEN_XXXX&DEV_YYYY` key to the exact count of present physical PCI Display devnodes—suppressing WDDM Indirect Display mirrors while preserving every real card on multi-GPU hosts.
- **Capability Handle:** `dxgi_vram` + `setupapi_cfgmgr32`
- **Code & Test Anchor:**
  - `crates/s2-adapter-windows/src/memory.rs`: `enumerate_dxgi_gpus`
  - `crates/s2-adapter-windows/src/devices.rs`: `count_present_pci_display_adapters`, `extract_pci_ven_dev`
  - `crates/s2-adapter-windows/src/lib.rs`: `live_memory_pools_dram_commit_and_dxgi`, `live_devices_and_gpu_exports`

---

### 2. DXGI `QueryVideoMemoryInfo().CurrentUsage` Is Per-Process vs. System-Wide `Budget`

- **OS Quirk / Trap:** `IDXGIAdapter3::QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, ...)` reports `CurrentUsage` strictly for the **calling process** (which is always `0` for `s2.exe`), whereas `Budget` reflects the WDDM video memory manager's system-wide available allocation budget remaining after accounting for other resident GPU workloads.
- **Observed Live Symptom:** Reading `local.CurrentUsage` directly reported `0 MiB` VRAM used (`100%` free) even when desktop compositors, browsers, or local inference engines were actively holding gigabytes of VRAM on the RX 7900 XTX.
- **Adapter Decision:** Compute live headroom from the system-wide DXGI budget: `available_mb = local_budget_mb.min(dedicated_vram_mb).saturating_sub(local_used_mb)` and `used_mb = dedicated_vram_mb.saturating_sub(available_mb)` (applying the same formula to `DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL` for `shared_gpu`). This preserves the Pool & Claims invariant `used_mb + available_mb == total_mb` without requiring privileged GPU performance counter providers.
- **Capability Handle:** `dxgi_vram`
- **Code & Test Anchor:**
  - `crates/s2-adapter-windows/src/memory.rs`: `enumerate_dxgi_gpus`, `collect_memory_pools`
  - `crates/s2-adapter-windows/src/lib.rs`: `live_memory_pools_dram_commit_and_dxgi`

---

### 3. `OpenProcess(PROCESS_VM_READ)` Fails on `LocalSystem`/`LocalService` `svchost.exe` Under Standard Token

- **OS Quirk / Trap:** Under a standard non-elevated Windows user token, `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, ...)` followed by `GetProcessMemoryInfo` fails with `ERROR_ACCESS_DENIED` on privileged `LocalSystem`, `LocalService`, `NetworkService`, and protected (`lsass.exe`) processes.
- **Observed Live Symptom:** `s2 this processes` and service runtime enrichment (`s2 this services EventLog`, `Dnscache`, `RpcSs`) reported `working_set_mb: 0` and `private_mb: 0` for core Windows `svchost.exe` host processes whenever `s2` ran without Administrator elevation.
- **Adapter Decision:** Switch both full process enumeration (`collect_processes`) and single-PID service enrichment (`pid_working_set_mb`) to `windows::Wdk::System::SystemInformation::NtQuerySystemInformation(SystemProcessInformation)`, which returns kernel-maintained `WorkingSetSize`, `PrivatePageCount`, `NumberOfThreads`, `ImageName`, and `InheritedFromUniqueProcessId` for all processes in a single snapshot without opening per-process handles. Validate buffer alignment and bounds across `STATUS_INFO_LENGTH_MISMATCH` retries, reserve `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` only for optional `exe_path`, and retain Toolhelp32 + `OpenProcess` purely as a defensive fallback.
- **Capability Handle:** `nt_process_info` *(bundled under `windows/win32+dxgi+scm`)*
- **Code & Test Anchor:**
  - `crates/s2-adapter-windows/src/processes.rs`: `for_each_nt_process`, `decode_nt_image_name`, `collect_processes`, `pid_working_set_mb`
  - `crates/s2-adapter-windows/src/lib.rs`: `live_privileged_service_eventlog_and_sata_parent_linkage`, `live_processes_contains_current_pid`

---

### 4. Protected System Service DACLs (`RpcSs`) Deny `EnumDependentServicesW` to Standard Callers

- **OS Quirk / Trap:** Critical system services such as `RpcSs` enforce hardened service DACLs that deny `SERVICE_ENUMERATE_DEPENDENTS` to standard non-admin tokens, causing `OpenServiceW` / `EnumDependentServicesW` to fail even though `SC_MANAGER_ENUMERATE_SERVICE` and `SERVICE_QUERY_CONFIG` succeed on the dependent services themselves.
- **Observed Live Symptom:** Running `s2 this service RpcSs stop --dry-run` or `s2 this services RpcSs` as a standard user returned `dependents_running: 0` and an empty `blast_radius`, silently hiding the catastrophic impact of stopping RPC Endpoint / Subsystem services.
- **Adapter Decision:** Attempt native `EnumDependentServicesW(SERVICE_ACTIVE)` first; whenever access is denied, fall back to building a live reverse dependency adjacency map from `EnumServicesStatusExW(SERVICE_WIN32, SERVICE_STATE_ALL)` + `QueryServiceConfigW(lpDependencies)` (`parse_multi_sz_dependencies`) across running services and running a breadth-first traversal (`bfs_running_dependents`). On `leo-desktop-01`, this accurately surfaced all **81 running transitive dependents** of `RpcSs` under a standard token.
- **Capability Handle:** `win32_scm`
- **Code & Test Anchor:**
  - `crates/s2-adapter-windows/src/services.rs`: `query_active_dependents_by_name`, `compute_running_dependents_from_scm`, `bfs_running_dependents`, `parse_multi_sz_dependencies`, `query_single_service_o1`, `enumerate_all_services`
  - `crates/s2-adapter-windows/src/lib.rs`: `live_service_verb_rpcss_stop_reports_blast_radius`, `live_service_dependencies_targets_rpcss`
  - `crates/s2-engine/src/lib.rs`: `services_having_dependencies_enable_disable_blast_radius_and_enriched_doctor`

---

### 5. Windows 11 Reports `"Windows 10 Pro"` in Registry `ProductName`

- **OS Quirk / Trap:** For backward-compatibility with legacy installers, Windows 11 leaves `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProductName` set to `"Windows 10 Pro"` (or `"Windows 10 Home"` / `"Enterprise"`) even on OS builds `>= 22000`.
- **Observed Live Symptom:** `s2 this` misreported `leo-desktop-01` (Windows 11 Pro 26H2) as `"Windows 10 Pro 26H2"`.
- **Adapter Decision:** Read `CurrentBuildNumber` (falling back to `CurrentBuild`), `DisplayVersion`, and `UBR` alongside `ProductName`. Whenever `build_num >= 22_000` and `ProductName` contains `"Windows 10"`, rewrite the prefix once to `"Windows 11"`, append `DisplayVersion` if absent, and emit `kernel_build` as `<CurrentBuildNumber>.<UBR>`.
- **Capability Handle:** `win32_host` *(bundled under `windows/win32+dxgi+scm`)*
- **Code & Test Anchor:**
  - `crates/s2-adapter-windows/src/host.rs`: `read_os_version_and_build`, `collect_host_facts`
  - `crates/s2-adapter-windows/src/lib.rs`: `live_host_facts_valid_and_cached_cpu`

---

### 6. SATA AHCI Controllers Live Under SetupAPI Class `HDC` & Idle GPUs Downclock PCIe Gen

- **OS Quirk / Trap:** Two distinct SetupAPI / PCIe hardware realities interact in `devices.rs`:
  1. Windows registers SATA AHCI host controllers under SetupAPI class **`HDC`** (IDE ATA/ATAPI / AHCI controllers), *not* `SCSIAdapter`. Filtering only `DiskDrive` and `SCSIAdapter` drops the PCI AHCI controller devnode and breaks `CM_Get_Parent` linkage for SATA drives.
  2. Discrete GPUs dynamically downclock PCIe link generation at idle via ASPM (for example, `DEVPKEY_PCI_CURRENT_LINK_SPEED = Gen1` on a `Gen4` card) while retaining their full physical lane width (`DEVPKEY_PCI_CURRENT_LINK_WIDTH == MAX`, e.g., `x16`).
- **Observed Live Symptom:** SATA SSDs (such as the Samsung 860 EVO on `leo-desktop-01`) appeared orphaned with `parent_id: null`, while the idle RX 7900 XTX in a full x16 slot triggered a false-positive `DEVICE_LINK_FULL_SPEED` (`bus.bottlenecked: true`) warning in `s2 this doctor`.
- **Adapter Decision:**
  1. Include `"hdc"` in `is_interesting_setup_class` and `is_storage_setup_class`, exempt storage classes from generic duplicate-name throttling, and classify `PCI` `HDC` controllers as `(BusFamily::sata, PortForm::sata_bay)` so `resolve_parent_links` (`CM_Get_Parent`) always links SATA disks to their AHCI parent controller.
  2. In `read_pcie_link_info(..., is_gpu)`, flag narrower physical lane width (`cur_width < max_width`) as a genuine PCIe slot bottleneck for all devices, while treating GPU-only Gen downclocking at full lane width as healthy power-saving idle (`speed_mbps = max_mbps`, detail `PCIe Gen<cur> x<w> (idle / max Gen<max> x<w>)`).
- **Capability Handle:** `setupapi_cfgmgr32`
- **Code & Test Anchor:**
  - `crates/s2-adapter-windows/src/devices.rs`: `is_interesting_setup_class`, `is_storage_setup_class`, `map_bus_and_port`, `resolve_parent_links`, `read_pcie_link_info`
  - `crates/s2-adapter-windows/src/lib.rs`: `live_privileged_service_eventlog_and_sata_parent_linkage`, `live_devices_and_gpu_exports`

---

### 7. PowerShell `@lan` Variable Splatting & Windows PowerShell 5.1 Trailing-Comma Stripping

- **OS Quirk / Trap:** Windows ships two ubiquitous PowerShell hosts (`powershell.exe` 5.1 and `pwsh` 7) with non-POSIX tokenization hazards:
  1. Leading `@` tokens (such as `@lan`) are intercepted by PowerShell as **variable splatting** (`@lan` expands to empty `[]` or throws a parser error before the native binary runs).
  2. Stock Windows `powershell.exe` 5.1 parses unquoted `,` as a PowerShell **array construction operator**, silently stripping trailing commas and reordering tokens before constructing `argv`.
- **Observed Live Symptom:** Early unquoted prototypes like `s2 @lan memory` and comma-chained batch commands (`s2 this memory, storage`) broke or silently dropped arguments when run directly in Windows PowerShell 5.1.
- **Adapter Decision:** Make the entire northbound S² CLI grammar **shell-proof without quotes** across `bash`, `zsh`, `fish`, `pwsh` 7, `powershell.exe` 5.1, and `cmd.exe`:
  - Replace `@target` prefixes with uniform hierarchical path targets (`this`, `usb/...`, `lan/all`).
  - Replace comma batch separators with explicit keyword connectors (`then` for sequential causal batches, `also` for concurrent scatter-gather).
  - Use shell-safe word operators (`eq`, `ne`, `gt`, `ge`, `lt`, `le`, `in`, `contains`, `and`, `or`, `not`) alongside bare boolean fields (`bus.bottlenecked`).
- **Capability Handle:** `shell_native_linq` *(northbound contract in `s2-engine`)*
- **Code & Test Anchor:**
  - `crates/s2-engine/src/linq_parser.rs`: `parse_tokens`, `parse_command_str`, `BatchMode`
  - `crates/s2-engine/src/lib.rs`: `watch_stream_detects_changed_fields_and_mutate_then_watch_converges`, `where_precedence_parens_string_ops_in_null_and_json_roundtrip`
