use crate::memory::total_dram_mb;
use crate::win32_util::{OwnedHandle, bytes_to_mb, from_wide_slice};
use s2_engine::S2Error;
use s2_spec::{ProcessRecord, RawProcessAtom};
use std::collections::HashMap;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

/// Fast PID -> executable name map via Toolhelp32 snapshot (no per-process `OpenProcess`).
pub fn pid_name_map() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let snap = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => return map,
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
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
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| S2Error::Adapter(format!("CreateToolhelp32Snapshot failed: {e}")))?;
    if snap.is_invalid() {
        return Err(S2Error::Adapter(
            "CreateToolhelp32Snapshot returned invalid handle".into(),
        ));
    }
    let snap = OwnedHandle(snap);

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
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

/// Fast single-PID working set lookup in MiB (O(1), used for point service lookups).
pub(crate) fn pid_working_set_mb(pid: u32) -> u64 {
    if pid == 0 {
        return 0;
    }
    let handle = match unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid)
    } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => return 0,
        },
    };

    let mut mem = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    if unsafe { GetProcessMemoryInfo(handle.raw(), &mut mem, mem.cb) }.is_ok() {
        bytes_to_mb(mem.WorkingSetSize as u64)
    } else {
        0
    }
}

fn inspect_process_details(pid: u32, path_buf: &mut [u16]) -> (u64, u64, String) {
    let handle = match unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid)
    } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(h) if !h.is_invalid() => OwnedHandle(h),
            _ => return (0, 0, String::new()),
        },
    };

    let mut mem = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    let (ws_mb, priv_mb) = if unsafe { GetProcessMemoryInfo(handle.raw(), &mut mem, mem.cb) }.is_ok()
    {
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
