use crate::memory::total_dram_mb;
use crate::win32_util::{OwnedHandle, bytes_to_mb, from_wide_slice};
use s2_engine::S2Error;
use s2_spec::{ProcessRecord, RawProcessAtom};
use std::collections::HashMap;
use std::mem::{align_of, size_of};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::STATUS_INFO_LENGTH_MISMATCH;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    QueryFullProcessImageNameW,
};
use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;
use windows::core::PWSTR;

const INITIAL_NT_BUFFER_U64S: usize = 65_536; // 512 KiB, 8-byte aligned
const MAX_NT_RETRIES: usize = 8;

/// Walk every entry returned by `NtQuerySystemInformation(SystemProcessInformation)` without
/// requiring per-process `OpenProcess` handles (works for `LocalSystem` / `LocalService` /
/// `lsass.exe` under a standard non-admin token).
///
/// The visitor returns `true` to continue iterating or `false` to stop early.
/// Returns `true` if `NtQuerySystemInformation` succeeded, or `false` if the caller should fall back.
fn for_each_nt_process(
    mut visitor: impl FnMut(&SYSTEM_PROCESS_INFORMATION, usize, usize) -> bool,
) -> bool {
    const {
        assert!(align_of::<u64>() >= align_of::<SYSTEM_PROCESS_INFORMATION>());
    }

    let mut buf = vec![0u64; INITIAL_NT_BUFFER_U64S];

    for _ in 0..MAX_NT_RETRIES {
        let byte_len = buf.len() * size_of::<u64>();
        let Ok(byte_len_u32) = u32::try_from(byte_len) else {
            return false;
        };
        let mut return_len: u32 = 0;
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                byte_len_u32,
                &mut return_len,
            )
        };

        if status == STATUS_INFO_LENGTH_MISMATCH {
            let needed = (return_len as usize)
                .max(byte_len.saturating_mul(2))
                .saturating_add(64 * 1024);
            buf.resize(needed.div_ceil(size_of::<u64>()), 0);
            continue;
        }

        if status.is_err() {
            return false;
        }

        let base_ptr = buf.as_ptr().cast::<u8>();
        let base_addr = base_ptr as usize;
        let end_addr = base_addr + byte_len;
        let struct_size = size_of::<SYSTEM_PROCESS_INFORMATION>();
        let struct_align = align_of::<SYSTEM_PROCESS_INFORMATION>();

        let mut offset = 0usize;
        loop {
            if offset.saturating_add(struct_size) > byte_len || !offset.is_multiple_of(struct_align)
            {
                break;
            }
            let entry = unsafe { &*(base_ptr.add(offset).cast::<SYSTEM_PROCESS_INFORMATION>()) };
            if !visitor(entry, base_addr, end_addr) {
                break;
            }
            if entry.NextEntryOffset == 0 {
                break;
            }
            let Some(next) = offset.checked_add(entry.NextEntryOffset as usize) else {
                break;
            };
            offset = next;
        }
        return true;
    }

    false
}

fn decode_nt_image_name(
    entry: &SYSTEM_PROCESS_INFORMATION,
    base_addr: usize,
    end_addr: usize,
    pid: u64,
) -> String {
    let raw_ptr = entry.ImageName.Buffer.0;
    let byte_len = entry.ImageName.Length as usize;
    if !raw_ptr.is_null() && byte_len >= 2 {
        let ptr_addr = raw_ptr as usize;
        if ptr_addr >= base_addr
            && ptr_addr
                .checked_add(byte_len)
                .is_some_and(|e| e <= end_addr)
            && ptr_addr.is_multiple_of(align_of::<u16>())
        {
            let wide = unsafe { std::slice::from_raw_parts(raw_ptr, byte_len / 2) };
            let name = from_wide_slice(wide);
            if !name.is_empty() {
                return name;
            }
        }
    }
    if pid == 0 {
        "System Idle Process".into()
    } else {
        String::new()
    }
}

/// Fast PID -> executable name map via Toolhelp32 snapshot (no per-process `OpenProcess`).
pub fn pid_name_map() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let snap = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => return map,
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap.raw(), &mut entry) }.is_err() {
        return map;
    }

    loop {
        let name = from_wide_slice(&entry.szExeFile);
        map.insert(entry.th32ProcessID, name);
        if unsafe { Process32NextW(snap.raw(), &mut entry) }.is_err() {
            break;
        }
    }

    map
}

pub fn collect_processes() -> Result<Vec<ProcessRecord>, S2Error> {
    let host_total_dram_mb = total_dram_mb();

    let mut out = Vec::new();
    let mut path_buf = vec![0u16; 1024];

    let ok = for_each_nt_process(|entry, base_addr, end_addr| {
        let pid = entry.UniqueProcessId.0 as usize as u64;
        // `Reserved2` in Microsoft's winternl.h `SYSTEM_PROCESS_INFORMATION` is `InheritedFromUniqueProcessId`.
        let parent_pid = entry.Reserved2 as usize as u64;
        let threads = entry.NumberOfThreads;
        let name = decode_nt_image_name(entry, base_addr, end_addr, pid);
        let working_set_mb = bytes_to_mb(entry.WorkingSetSize as u64);
        let private_mb = bytes_to_mb(entry.PrivatePageCount as u64);

        let exe_path = if let Ok(pid32) = u32::try_from(pid)
            && pid32 > 0
        {
            query_process_exe_path(pid32, &mut path_buf)
        } else {
            String::new()
        };

        out.push(ProcessRecord::from_atom(RawProcessAtom {
            pid,
            parent_pid,
            name,
            working_set_mb,
            private_mb,
            threads,
            exe_path,
            host_total_dram_mb,
        }));
        true
    });

    if ok {
        return Ok(out);
    }

    collect_processes_toolhelp(host_total_dram_mb)
}

fn collect_processes_toolhelp(host_total_dram_mb: u64) -> Result<Vec<ProcessRecord>, S2Error> {
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| S2Error::Adapter(format!("CreateToolhelp32Snapshot failed: {e}")))?;
    if snap.is_invalid() {
        return Err(S2Error::Adapter(
            "CreateToolhelp32Snapshot returned invalid handle".into(),
        ));
    }
    let snap = OwnedHandle(snap);

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap.raw(), &mut entry) }.is_err() {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    let mut path_buf = vec![0u16; 1024];

    loop {
        let pid = entry.th32ProcessID;
        let parent_pid = entry.th32ParentProcessID as u64;
        let threads = entry.cntThreads;
        let name = from_wide_slice(&entry.szExeFile);

        let (working_set_mb, private_mb, exe_path) = if pid > 0 {
            inspect_process_details(pid, &mut path_buf)
        } else {
            (0, 0, String::new())
        };

        out.push(ProcessRecord::from_atom(RawProcessAtom {
            pid: pid as u64,
            parent_pid,
            name,
            working_set_mb,
            private_mb,
            threads,
            exe_path,
            host_total_dram_mb,
        }));

        if unsafe { Process32NextW(snap.raw(), &mut entry) }.is_err() {
            break;
        }
    }

    Ok(out)
}

/// Fast single-PID working set lookup in MiB via `NtQuerySystemInformation(SystemProcessInformation)`
/// so privileged `LocalSystem`/`LocalService` hosts (e.g. `EventLog`, `Dnscache`, `RpcSs`) report
/// accurate resident working set even under a standard non-admin token.
pub(crate) fn pid_working_set_mb(pid: u32) -> u64 {
    if pid == 0 {
        return 0;
    }

    let target_pid = pid as usize;
    let mut found: Option<u64> = None;
    let ok = for_each_nt_process(|entry, _, _| {
        if entry.UniqueProcessId.0 as usize == target_pid {
            found = Some(bytes_to_mb(entry.WorkingSetSize as u64));
            return false;
        }
        true
    });
    if ok {
        return found.unwrap_or(0);
    }

    pid_working_set_mb_open_process(pid)
}

fn pid_working_set_mb_open_process(pid: u32) -> u64 {
    let handle = match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            false,
            pid,
        )
    } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => return 0,
        },
    };

    let mut mem = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    if unsafe { GetProcessMemoryInfo(handle.raw(), &mut mem, mem.cb) }.is_ok() {
        bytes_to_mb(mem.WorkingSetSize as u64)
    } else {
        0
    }
}

fn query_process_exe_path(pid: u32, path_buf: &mut [u16]) -> String {
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => return String::new(),
    };
    let mut len = path_buf.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(
            handle.raw(),
            PROCESS_NAME_WIN32,
            PWSTR(path_buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_ok()
    {
        from_wide_slice(&path_buf[..(len as usize).min(path_buf.len())])
    } else {
        String::new()
    }
}

fn inspect_process_details(pid: u32, path_buf: &mut [u16]) -> (u64, u64, String) {
    let handle = match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            false,
            pid,
        )
    } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => return (0, 0, String::new()),
        },
    };

    let mut mem = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    let (ws_mb, priv_mb) =
        if unsafe { GetProcessMemoryInfo(handle.raw(), &mut mem, mem.cb) }.is_ok() {
            (
                bytes_to_mb(mem.WorkingSetSize as u64),
                bytes_to_mb(mem.PagefileUsage as u64),
            )
        } else {
            (0, 0)
        };

    let mut len = path_buf.len() as u32;
    let exe_path = if unsafe {
        QueryFullProcessImageNameW(
            handle.raw(),
            PROCESS_NAME_WIN32,
            PWSTR(path_buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_ok()
    {
        from_wide_slice(&path_buf[..(len as usize).min(path_buf.len())])
    } else {
        String::new()
    };

    (ws_mb, priv_mb, exe_path)
}
