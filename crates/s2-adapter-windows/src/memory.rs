use crate::win32_util::{bytes_to_mb, from_pwstr, from_wide_slice, to_wide};
use s2_engine::S2Error;
use s2_spec::{MemoryMedium, MemoryPool, RawMemoryPoolAtom};
use std::collections::HashMap;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
    IDXGIFactory1,
};
use windows::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_LARGE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::core::{Interface, PCWSTR};

struct OwnedPdhQuery(PDH_HQUERY);

impl OwnedPdhQuery {
    fn raw(&self) -> PDH_HQUERY {
        self.0
    }
}

impl Drop for OwnedPdhQuery {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = PdhCloseQuery(self.0);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct DxgiGpuInfo {
    pub index: usize,
    pub name: String,
    pub vendor: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub luid_low: u32,
    pub luid_high: i32,
    pub dedicated_vram_mb: u64,
    pub local_used_mb: u64,
    pub local_budget_mb: u64,
    pub shared_system_mb: u64,
    pub non_local_used_mb: u64,
    pub non_local_budget_mb: u64,
}

/// Fast physical DRAM total in MiB (used by `processes()` for `memory_share`).
pub fn total_dram_mb() -> u64 {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) };
    if ok.is_ok() {
        bytes_to_mb(mem.ullTotalPhys)
    } else {
        0
    }
}

/// Enumerate hardware DXGI GPU adapters and query live video memory usage/budgets.
pub fn enumerate_dxgi_gpus() -> Vec<DxgiGpuInfo> {
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(f) => f,
        Err(_) => return Vec::new(),
    };

    let pci_display_counts = crate::devices::count_present_pci_display_adapters();
    let mut emitted_pci_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut gpus = Vec::new();
    let mut seen_luids = std::collections::HashSet::new();
    let mut raw_idx: u32 = 0;

    loop {
        let adapter = match unsafe { factory.EnumAdapters1(raw_idx) } {
            Ok(a) => a,
            Err(_) => break,
        };
        raw_idx += 1;

        let desc = match unsafe { adapter.GetDesc1() } {
            Ok(d) => d,
            Err(_) => continue,
        };

        // Skip software Microsoft Basic Render Driver / WARP adapters.
        if (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0 {
            continue;
        }

        // Deduplicate by AdapterLuid (DisplayLink / WDDM Indirect Display Drivers can cause
        // DXGI EnumAdapters1 to emit duplicate adapter entries backed by the same physical GPU).
        if !seen_luids.insert((desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart)) {
            continue;
        }

        // Guard against WDDM Indirect Display Drivers (e.g. DisplayLink USB adapters) that
        // expose a separate AdapterLuid mirroring the primary PCI GPU's VendorId/DeviceId/VRAM.
        // Cap per-PCI VEN/DEV entries to the actual number of present PCI Display PnP devnodes.
        let pci_key = format!("VEN_{:04X}&DEV_{:04X}", desc.VendorId, desc.DeviceId);
        if let Some(&phys_count) = pci_display_counts.get(&pci_key) {
            let emitted = emitted_pci_counts.entry(pci_key).or_insert(0);
            if *emitted >= phys_count {
                continue;
            }
            *emitted += 1;
        }

        let name = from_wide_slice(&desc.Description).trim().to_owned();
        let vendor = pci_vendor_name(desc.VendorId);
        let dedicated_vram_mb = bytes_to_mb(desc.DedicatedVideoMemory as u64);
        let shared_system_mb = bytes_to_mb(desc.SharedSystemMemory as u64);

        let (local_used_mb, local_budget_mb, non_local_used_mb, non_local_budget_mb) =
            if let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() {
                let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                let local_ok = unsafe {
                    adapter3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local)
                }
                .is_ok();

                let mut non_local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                let non_local_ok = unsafe {
                    adapter3.QueryVideoMemoryInfo(
                        0,
                        DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
                        &mut non_local,
                    )
                }
                .is_ok();

                (
                    if local_ok {
                        bytes_to_mb(local.CurrentUsage)
                    } else {
                        0
                    },
                    if local_ok {
                        bytes_to_mb(local.Budget)
                    } else {
                        0
                    },
                    if non_local_ok {
                        bytes_to_mb(non_local.CurrentUsage)
                    } else {
                        0
                    },
                    if non_local_ok {
                        bytes_to_mb(non_local.Budget)
                    } else {
                        0
                    },
                )
            } else {
                (0, 0, 0, 0)
            };

        let index = gpus.len();
        gpus.push(DxgiGpuInfo {
            index,
            name: if name.is_empty() {
                format!("GPU Adapter {index}")
            } else {
                name
            },
            vendor,
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            luid_low: desc.AdapterLuid.LowPart,
            luid_high: desc.AdapterLuid.HighPart,
            dedicated_vram_mb,
            local_used_mb,
            local_budget_mb,
            shared_system_mb,
            non_local_used_mb,
            non_local_budget_mb,
        });
    }

    gpus
}

pub fn collect_memory_pools() -> Result<Vec<MemoryPool>, S2Error> {
    let mut pools = Vec::new();

    // 1. System Physical DRAM via GlobalMemoryStatusEx
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut mem) }
        .map_err(|e| S2Error::Adapter(format!("GlobalMemoryStatusEx failed: {e}")))?;

    let dram_total_mb = bytes_to_mb(mem.ullTotalPhys);
    let dram_avail_mb = bytes_to_mb(mem.ullAvailPhys);
    let dram_used_mb = dram_total_mb.saturating_sub(dram_avail_mb);
    pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
        id: "dram-system".into(),
        name: "System Physical DRAM".into(),
        medium: MemoryMedium::dram,
        adapter: "system".into(),
        total_mb: dram_total_mb,
        used_mb: dram_used_mb,
        available_mb: dram_avail_mb,
    }));

    // 2. System OS Commit / Pagefile via GetPerformanceInfo
    let mut perf = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    if unsafe { GetPerformanceInfo(&mut perf, perf.cb) }.is_ok() {
        let page_size = perf.PageSize as u64;
        let commit_total_mb = bytes_to_mb((perf.CommitLimit as u64).saturating_mul(page_size));
        let commit_used_mb = bytes_to_mb((perf.CommitTotal as u64).saturating_mul(page_size));
        let commit_avail_mb = commit_total_mb.saturating_sub(commit_used_mb);
        pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
            id: "commit-system".into(),
            name: "System OS Virtual Commit".into(),
            medium: MemoryMedium::commit,
            adapter: "system".into(),
            total_mb: commit_total_mb,
            used_mb: commit_used_mb,
            available_mb: commit_avail_mb,
        }));
    }

    // 3. Hardware GPU Dedicated VRAM & Shared System Aperture via DXGI 1.4 + Win32 PDH
    let dxgi_gpus = enumerate_dxgi_gpus();
    let pdh_gpu_mem = if dxgi_gpus.is_empty() {
        HashMap::new()
    } else {
        query_pdh_gpu_memory_by_luid()
    };

    for gpu in dxgi_gpus {
        let pdh_usage = pdh_gpu_mem.get(&(gpu.luid_low, gpu.luid_high)).copied();

        if gpu.dedicated_vram_mb > 0 {
            let (vram_used_mb, vram_avail_mb) = match pdh_usage {
                Some((pdh_ded_mb, _)) if pdh_ded_mb > 0 => {
                    let used = pdh_ded_mb.min(gpu.dedicated_vram_mb);
                    (used, gpu.dedicated_vram_mb.saturating_sub(used))
                }
                _ => {
                    let avail = if gpu.local_budget_mb > 0 {
                        gpu.local_budget_mb
                            .min(gpu.dedicated_vram_mb)
                            .saturating_sub(gpu.local_used_mb)
                    } else {
                        gpu.dedicated_vram_mb.saturating_sub(gpu.local_used_mb)
                    };
                    (gpu.dedicated_vram_mb.saturating_sub(avail), avail)
                }
            };
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: format!("vram-gpu-{}", gpu.index),
                name: format!("{} Dedicated VRAM", gpu.name),
                medium: MemoryMedium::vram,
                adapter: gpu.name.clone(),
                total_mb: gpu.dedicated_vram_mb,
                used_mb: vram_used_mb,
                available_mb: vram_avail_mb,
            }));
        }

        if gpu.shared_system_mb > 0 {
            let (shared_used_mb, shared_avail_mb) = match pdh_usage {
                Some((_, pdh_shared_mb)) => {
                    let used = pdh_shared_mb.min(gpu.shared_system_mb);
                    (used, gpu.shared_system_mb.saturating_sub(used))
                }
                None => {
                    let avail = if gpu.non_local_budget_mb > 0 {
                        gpu.non_local_budget_mb
                            .min(gpu.shared_system_mb)
                            .saturating_sub(gpu.non_local_used_mb)
                    } else {
                        gpu.shared_system_mb.saturating_sub(gpu.non_local_used_mb)
                    };
                    (gpu.shared_system_mb.saturating_sub(avail), avail)
                }
            };
            pools.push(MemoryPool::from_atom(RawMemoryPoolAtom {
                id: format!("shared-gpu-{}", gpu.index),
                name: format!("{} Shared System Aperture", gpu.name),
                medium: MemoryMedium::shared_gpu,
                adapter: gpu.name.clone(),
                total_mb: gpu.shared_system_mb,
                used_mb: shared_used_mb,
                available_mb: shared_avail_mb,
            }));
        }
    }

    Ok(pools)
}

/// Parse a Windows PDH `\GPU Adapter Memory(*)` instance name of the form
/// `luid_0x{high:08x}_0x{low:08x}_phys_{n}` (case-insensitive) into `(luid.LowPart, luid.HighPart)`.
///
/// Note: Windows PDH formats the LUID with `HighPart` first and `LowPart` second, e.g.
/// `luid_0x00000000_0x00012e66_phys_0` -> `(0x0001_2e66_u32, 0_i32)`.
pub(crate) fn parse_pdh_gpu_luid_instance(instance: &str) -> Option<(u32, i32)> {
    let trimmed = instance.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = lower.strip_prefix("luid_")?;
    let mut parts = rest.split('_');
    let high_part = parts.next()?.strip_prefix("0x")?;
    let low_part = parts.next()?.strip_prefix("0x")?;
    let phys_tag = parts.next()?;
    let phys_idx = parts.next()?;
    if phys_tag != "phys" || phys_idx.is_empty() || !phys_idx.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if parts.next().is_some() {
        return None;
    }
    let high_u32 = u32::from_str_radix(high_part, 16).ok()?;
    let low_u32 = u32::from_str_radix(low_part, 16).ok()?;
    Some((low_u32, high_u32 as i32))
}

/// Query true cross-process GPU Dedicated & Shared memory usage via Win32 PDH
/// (`\GPU Adapter Memory(*)\Dedicated Usage` and `\GPU Adapter Memory(*)\Shared Usage`).
///
/// Returns a map from `(luid.LowPart, luid.HighPart)` to `(dedicated_used_mb, shared_used_mb)`.
/// Fails gracefully to an empty map if the PDH provider is unavailable.
pub(crate) fn query_pdh_gpu_memory_by_luid() -> HashMap<(u32, i32), (u64, u64)> {
    let mut raw_query = PDH_HQUERY::default();
    if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut raw_query) } != ERROR_SUCCESS.0
        || raw_query.is_invalid()
    {
        return HashMap::new();
    }
    let query = OwnedPdhQuery(raw_query);

    let ded_path = to_wide(r"\GPU Adapter Memory(*)\Dedicated Usage");
    let shared_path = to_wide(r"\GPU Adapter Memory(*)\Shared Usage");

    let mut ded_counter = PDH_HCOUNTER::default();
    let mut shared_counter = PDH_HCOUNTER::default();
    let ded_ok = unsafe {
        PdhAddEnglishCounterW(query.raw(), PCWSTR(ded_path.as_ptr()), 0, &mut ded_counter)
    } == ERROR_SUCCESS.0
        && !ded_counter.is_invalid();
    let shared_ok = unsafe {
        PdhAddEnglishCounterW(
            query.raw(),
            PCWSTR(shared_path.as_ptr()),
            0,
            &mut shared_counter,
        )
    } == ERROR_SUCCESS.0
        && !shared_counter.is_invalid();

    if !ded_ok && !shared_ok {
        return HashMap::new();
    }

    if unsafe { PdhCollectQueryData(query.raw()) } != ERROR_SUCCESS.0 {
        return HashMap::new();
    }

    let mut bytes_by_luid: HashMap<(u32, i32), (u64, u64)> = HashMap::new();

    if ded_ok {
        for (luid, bytes) in read_pdh_gpu_counter_bytes(ded_counter) {
            let entry = bytes_by_luid.entry(luid).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(bytes);
        }
    }

    if shared_ok {
        for (luid, bytes) in read_pdh_gpu_counter_bytes(shared_counter) {
            let entry = bytes_by_luid.entry(luid).or_insert((0, 0));
            entry.1 = entry.1.saturating_add(bytes);
        }
    }

    bytes_by_luid
        .into_iter()
        .map(|(luid, (ded_bytes, shared_bytes))| {
            (luid, (bytes_to_mb(ded_bytes), bytes_to_mb(shared_bytes)))
        })
        .collect()
}

fn read_pdh_gpu_counter_bytes(counter: PDH_HCOUNTER) -> Vec<((u32, i32), u64)> {
    let mut buf_size: u32 = 0;
    let mut item_count: u32 = 0;
    let probe_status = unsafe {
        PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut buf_size, &mut item_count, None)
    };
    if probe_status != PDH_MORE_DATA || buf_size == 0 || item_count == 0 {
        return Vec::new();
    }

    let item_size = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let cap_elems = (buf_size as usize).div_ceil(item_size);
    let mut buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> =
        vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); cap_elems];
    let mut actual_buf_size = (cap_elems * item_size) as u32;
    let mut actual_count: u32 = 0;

    let read_status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_LARGE,
            &mut actual_buf_size,
            &mut actual_count,
            Some(buf.as_mut_ptr()),
        )
    };
    if read_status != ERROR_SUCCESS.0 {
        return Vec::new();
    }

    let count = (actual_count as usize).min(buf.len());
    let mut out = Vec::with_capacity(count);
    for item in &buf[..count] {
        let cstatus = item.FmtValue.CStatus;
        if cstatus != PDH_CSTATUS_VALID_DATA && cstatus != PDH_CSTATUS_NEW_DATA {
            continue;
        }
        let name = unsafe { from_pwstr(item.szName) };
        let Some(luid) = parse_pdh_gpu_luid_instance(&name) else {
            continue;
        };
        let raw_val = unsafe { item.FmtValue.Anonymous.largeValue };
        if raw_val >= 0 {
            out.push((luid, raw_val as u64));
        }
    }
    out
}

pub fn pci_vendor_name(vendor_id: u32) -> String {
    match vendor_id {
        0x10DE => "NVIDIA".into(),
        0x1002 | 0x1022 => "AMD".into(),
        0x8086 => "Intel".into(),
        0x1414 => "Microsoft".into(),
        0x5143 | 0x17CB => "Qualcomm".into(),
        0x15AD => "VMware".into(),
        0x1AF4 => "Red Hat (VirtIO)".into(),
        other => format!("PCI\\VEN_{other:04X}"),
    }
}
