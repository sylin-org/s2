use crate::win32_util::{bytes_to_mb, from_pwstr, from_wide_slice, to_wide};
use s2_engine::S2Error;
use s2_spec::{
    MemoryEvidence, MemoryMeasurementKind, MemoryMedium, MemoryPool, RawMemoryPoolAtom,
};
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
    pub local_budget_queried: bool,
    pub shared_system_mb: u64,
    pub non_local_used_mb: u64,
    pub non_local_budget_mb: u64,
    pub non_local_budget_queried: bool,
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

        let (
            local_used_mb,
            local_budget_mb,
            local_budget_queried,
            non_local_used_mb,
            non_local_budget_mb,
            non_local_budget_queried,
        ) = if let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() {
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
                local_ok && local.Budget > 0,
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
                non_local_ok && non_local.Budget > 0,
            )
        } else {
            (0, 0, false, 0, 0, false)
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
            local_budget_queried,
            shared_system_mb,
            non_local_used_mb,
            non_local_budget_mb,
            non_local_budget_queried,
        });
    }

    gpus
}

/// Synthesizes per-GPU dedicated VRAM and shared aperture [`MemoryPool`] records from DXGI
/// adapter metadata and optional cross-process Win32 PDH readings, preserving honest 3-tier
/// measurement provenance (`computed_from_usage` -> `os_budget` -> `capacity_only`).
pub fn synthesize_gpu_memory_pools(
    gpus: &[DxgiGpuInfo],
    pdh_gpu_mem: &HashMap<(u32, i32), (u64, u64)>,
) -> Vec<MemoryPool> {
    let mut pools = Vec::new();

    for gpu in gpus {
        let pdh_usage = pdh_gpu_mem.get(&(gpu.luid_low, gpu.luid_high)).copied();

        if gpu.dedicated_vram_mb > 0 {
            let os_budget_mb =
                (gpu.local_budget_queried && gpu.local_budget_mb > 0).then_some(gpu.local_budget_mb);
            let (vram_used_mb, vram_avail_mb, evidence) = if let Some((pdh_ded_mb, _)) = pdh_usage {
                let used = pdh_ded_mb.min(gpu.dedicated_vram_mb);
                let avail = gpu.dedicated_vram_mb.saturating_sub(used);
                (
                    used,
                    avail,
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::computed_from_usage,
                        measurement_source: "win32:pdh_gpu_adapter_memory".to_owned(),
                        reported_free_mb: None,
                        reserved_mb: None,
                        os_budget_mb,
                    },
                )
            } else if gpu.local_budget_queried && gpu.local_budget_mb > 0 {
                let effective_budget = gpu.local_budget_mb.min(gpu.dedicated_vram_mb);
                let used = gpu.local_used_mb.min(gpu.dedicated_vram_mb);
                let avail = effective_budget.saturating_sub(gpu.local_used_mb);
                (
                    used,
                    avail,
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::os_budget,
                        measurement_source: "win32:dxgi_budget".to_owned(),
                        reported_free_mb: None,
                        reserved_mb: None,
                        os_budget_mb: Some(gpu.local_budget_mb),
                    },
                )
            } else {
                (
                    0,
                    0,
                    MemoryEvidence {
                        measurement_kind: MemoryMeasurementKind::capacity_only,
                        measurement_source: "win32:dxgi_capacity_only".to_owned(),
                        reported_free_mb: None,
                        reserved_mb: None,
                        os_budget_mb: None,
                    },
                )
            };

            pools.push(MemoryPool::from_measured(
                RawMemoryPoolAtom {
                    id: format!("vram-gpu-{}", gpu.index),
                    name: format!("{} Dedicated VRAM", gpu.name),
                    medium: MemoryMedium::vram,
                    adapter: gpu.name.clone(),
                    total_mb: gpu.dedicated_vram_mb,
                    used_mb: vram_used_mb,
                    available_mb: vram_avail_mb,
                },
                evidence,
            ));
        }

        if gpu.shared_system_mb > 0 {
            let os_budget_mb = (gpu.non_local_budget_queried && gpu.non_local_budget_mb > 0)
                .then_some(gpu.non_local_budget_mb);
            let (shared_used_mb, shared_avail_mb, evidence) =
                if let Some((_, pdh_shared_mb)) = pdh_usage {
                    let used = pdh_shared_mb.min(gpu.shared_system_mb);
                    let avail = gpu.shared_system_mb.saturating_sub(used);
                    (
                        used,
                        avail,
                        MemoryEvidence {
                            measurement_kind: MemoryMeasurementKind::computed_from_usage,
                            measurement_source: "win32:pdh_gpu_adapter_memory".to_owned(),
                            reported_free_mb: None,
                            reserved_mb: None,
                            os_budget_mb,
                        },
                    )
                } else if gpu.non_local_budget_queried && gpu.non_local_budget_mb > 0 {
                    let effective_budget = gpu.non_local_budget_mb.min(gpu.shared_system_mb);
                    let used = gpu.non_local_used_mb.min(gpu.shared_system_mb);
                    let avail = effective_budget.saturating_sub(gpu.non_local_used_mb);
                    (
                        used,
                        avail,
                        MemoryEvidence {
                            measurement_kind: MemoryMeasurementKind::os_budget,
                            measurement_source: "win32:dxgi_budget".to_owned(),
                            reported_free_mb: None,
                            reserved_mb: None,
                            os_budget_mb: Some(gpu.non_local_budget_mb),
                        },
                    )
                } else {
                    (
                        0,
                        0,
                        MemoryEvidence {
                            measurement_kind: MemoryMeasurementKind::capacity_only,
                            measurement_source: "win32:dxgi_capacity_only".to_owned(),
                            reported_free_mb: None,
                            reserved_mb: None,
                            os_budget_mb: None,
                        },
                    )
                };

            pools.push(MemoryPool::from_measured(
                RawMemoryPoolAtom {
                    id: format!("shared-gpu-{}", gpu.index),
                    name: format!("{} Shared System Aperture", gpu.name),
                    medium: MemoryMedium::shared_gpu,
                    adapter: gpu.name.clone(),
                    total_mb: gpu.shared_system_mb,
                    used_mb: shared_used_mb,
                    available_mb: shared_avail_mb,
                },
                evidence,
            ));
        }
    }

    pools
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
    pools.push(MemoryPool::from_measured(
        RawMemoryPoolAtom {
            id: "dram-system".into(),
            name: "System Physical DRAM".into(),
            medium: MemoryMedium::dram,
            adapter: "system".into(),
            total_mb: dram_total_mb,
            used_mb: dram_used_mb,
            available_mb: dram_avail_mb,
        },
        MemoryEvidence {
            measurement_kind: MemoryMeasurementKind::direct_free,
            measurement_source: "win32:global_memory_status".to_owned(),
            reported_free_mb: Some(dram_avail_mb),
            reserved_mb: None,
            os_budget_mb: None,
        },
    ));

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
        pools.push(MemoryPool::from_measured(
            RawMemoryPoolAtom {
                id: "commit-system".into(),
                name: "System OS Virtual Commit".into(),
                medium: MemoryMedium::commit,
                adapter: "system".into(),
                total_mb: commit_total_mb,
                used_mb: commit_used_mb,
                available_mb: commit_avail_mb,
            },
            MemoryEvidence {
                measurement_kind: MemoryMeasurementKind::computed_from_usage,
                measurement_source: "win32:get_performance_info".to_owned(),
                reported_free_mb: None,
                reserved_mb: None,
                os_budget_mb: None,
            },
        ));
    }

    // 3. Hardware GPU Dedicated VRAM & Shared System Aperture via DXGI 1.4 + Win32 PDH
    let dxgi_gpus = enumerate_dxgi_gpus();
    let pdh_gpu_mem = if dxgi_gpus.is_empty() {
        HashMap::new()
    } else {
        query_pdh_gpu_memory_by_luid()
    };

    pools.extend(synthesize_gpu_memory_pools(&dxgi_gpus, &pdh_gpu_mem));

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

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::PressureLevel;

    fn sample_gpu(
        index: usize,
        name: &str,
        luid_low: u32,
        local_budget: Option<(u64, u64)>,
        non_local_budget: Option<(u64, u64)>,
    ) -> DxgiGpuInfo {
        let (local_budget_queried, local_budget_mb, local_used_mb) = match local_budget {
            Some((budget, used)) => (true, budget, used),
            None => (false, 0, 0),
        };
        let (non_local_budget_queried, non_local_budget_mb, non_local_used_mb) =
            match non_local_budget {
                Some((budget, used)) => (true, budget, used),
                None => (false, 0, 0),
            };
        DxgiGpuInfo {
            index,
            name: name.to_owned(),
            vendor: "NVIDIA".to_owned(),
            vendor_id: 0x10DE,
            device_id: 0x2684,
            luid_low,
            luid_high: 0,
            dedicated_vram_mb: 24_576,
            local_used_mb,
            local_budget_mb,
            local_budget_queried,
            shared_system_mb: 32_768,
            non_local_used_mb,
            non_local_budget_mb,
            non_local_budget_queried,
        }
    }

    #[test]
    fn pdh_cross_process_reading_including_idle_zero_reports_computed_from_usage() {
        let gpus = vec![
            sample_gpu(
                0,
                "NVIDIA RTX 4090 Active",
                0x1001,
                Some((22_000, 512)),
                Some((30_000, 128)),
            ),
            sample_gpu(
                1,
                "NVIDIA RTX 4090 Idle",
                0x1002,
                Some((22_500, 0)),
                Some((31_000, 0)),
            ),
        ];
        let pdh = HashMap::from([
            ((0x1001, 0), (4_096, 1_024)),
            // Idle GPU with valid PDH reading of 0 MiB dedicated & 0 MiB shared
            ((0x1002, 0), (0, 0)),
        ]);

        let pools = synthesize_gpu_memory_pools(&gpus, &pdh);
        assert_eq!(pools.len(), 4);

        let vram0 = pools.iter().find(|p| p.id == "vram-gpu-0").unwrap();
        assert_eq!(
            vram0.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(vram0.measurement_source, "win32:pdh_gpu_adapter_memory");
        assert_eq!(vram0.used_mb, 4_096);
        assert_eq!(vram0.available_mb, 20_480);
        assert_eq!(vram0.os_budget_mb, Some(22_000));
        assert_eq!(vram0.reported_free_mb, None);
        assert!(vram0.available_measured);

        let shared0 = pools.iter().find(|p| p.id == "shared-gpu-0").unwrap();
        assert_eq!(
            shared0.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(shared0.measurement_source, "win32:pdh_gpu_adapter_memory");
        assert_eq!(shared0.used_mb, 1_024);
        assert_eq!(shared0.available_mb, 31_744);
        assert_eq!(shared0.os_budget_mb, Some(30_000));

        // 0 MiB PDH reading MUST be accepted as a live measurement (not fall back to DXGI).
        let vram1 = pools.iter().find(|p| p.id == "vram-gpu-1").unwrap();
        assert_eq!(
            vram1.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(vram1.measurement_source, "win32:pdh_gpu_adapter_memory");
        assert_eq!(vram1.used_mb, 0);
        assert_eq!(vram1.available_mb, 24_576);
        assert_eq!(vram1.os_budget_mb, Some(22_500));
        assert!(vram1.available_measured);
    }

    #[test]
    fn dxgi_budget_fallback_without_pdh_marks_os_budget_distinct_from_direct_free() {
        let gpus = vec![sample_gpu(
            0,
            "NVIDIA RTX 4090",
            0x2001,
            Some((21_000, 1_000)),
            Some((28_000, 500)),
        )];
        let pdh = HashMap::new();

        let pools = synthesize_gpu_memory_pools(&gpus, &pdh);
        assert_eq!(pools.len(), 2);

        let vram = &pools[0];
        assert_eq!(vram.id, "vram-gpu-0");
        assert_eq!(vram.measurement_kind, MemoryMeasurementKind::os_budget);
        assert_eq!(vram.measurement_source, "win32:dxgi_budget");
        assert_eq!(vram.os_budget_mb, Some(21_000));
        assert_eq!(vram.reported_free_mb, None);
        assert_eq!(vram.used_mb, 1_000);
        assert_eq!(vram.available_mb, 20_000);
        assert!(vram.available_measured);

        let shared = &pools[1];
        assert_eq!(shared.id, "shared-gpu-0");
        assert_eq!(shared.measurement_kind, MemoryMeasurementKind::os_budget);
        assert_eq!(shared.measurement_source, "win32:dxgi_budget");
        assert_eq!(shared.os_budget_mb, Some(28_000));
        assert_eq!(shared.used_mb, 500);
        assert_eq!(shared.available_mb, 27_500);
        assert!(shared.available_measured);
    }

    #[test]
    fn missing_pdh_and_dxgi_budget_yields_capacity_only_with_zero_available() {
        let gpus = vec![sample_gpu(0, "Headless Compute GPU", 0x3001, None, None)];
        let pdh = HashMap::new();

        let pools = synthesize_gpu_memory_pools(&gpus, &pdh);
        assert_eq!(pools.len(), 2);

        for pool in &pools {
            assert_eq!(pool.measurement_kind, MemoryMeasurementKind::capacity_only);
            assert_eq!(pool.measurement_source, "win32:dxgi_capacity_only");
            assert_eq!(pool.used_mb, 0);
            assert_eq!(pool.available_mb, 0);
            assert!(!pool.available_measured);
            assert_eq!(pool.os_budget_mb, None);
            assert_eq!(pool.reported_free_mb, None);
            assert_eq!(pool.usage_ratio, 0.0);
            assert_eq!(pool.pressure, PressureLevel::ok);
        }
    }

    #[test]
    fn multi_gpu_emits_independent_vram_pools_with_mixed_provenance() {
        let gpus = vec![
            sample_gpu(
                0,
                "NVIDIA RTX 4090 Primary",
                0x4001,
                Some((22_000, 500)),
                Some((30_000, 200)),
            ),
            sample_gpu(
                1,
                "NVIDIA RTX 4090 Secondary",
                0x4002,
                None,
                Some((28_000, 100)),
            ),
        ];
        // Only GPU 0 has PDH telemetry; GPU 1 has neither PDH nor local DXGI budget (capacity_only),
        // while its non-local shared budget succeeded (os_budget).
        let pdh = HashMap::from([((0x4001, 0), (8_192, 2_048))]);

        let pools = synthesize_gpu_memory_pools(&gpus, &pdh);
        let vram0 = pools.iter().find(|p| p.id == "vram-gpu-0").unwrap();
        let vram1 = pools.iter().find(|p| p.id == "vram-gpu-1").unwrap();
        let shared1 = pools.iter().find(|p| p.id == "shared-gpu-1").unwrap();

        assert_eq!(vram0.adapter, "NVIDIA RTX 4090 Primary");
        assert_eq!(
            vram0.measurement_kind,
            MemoryMeasurementKind::computed_from_usage
        );
        assert_eq!(vram0.available_mb, 16_384);
        assert!(vram0.available_measured);

        assert_eq!(vram1.adapter, "NVIDIA RTX 4090 Secondary");
        assert_eq!(vram1.measurement_kind, MemoryMeasurementKind::capacity_only);
        assert_eq!(vram1.available_mb, 0);
        assert!(!vram1.available_measured);

        assert_eq!(shared1.measurement_kind, MemoryMeasurementKind::os_budget);
        assert_eq!(shared1.available_mb, 27_900);
        assert!(shared1.available_measured);
    }
}
