use crate::win32_util::{from_wide_slice, read_reg_string, read_reg_u32};
use s2_engine::{HostFacts, S2Error};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::SystemInformation::{
    ComputerNameDnsHostname, GetComputerNameExW, GetLogicalProcessorInformationEx, GetSystemInfo,
    GetTickCount64, RelationProcessorCore, SYSTEM_INFO, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetSystemTimes,
};
use windows::core::PWSTR;

#[derive(Clone, Copy, Debug)]
struct CpuSample {
    idle: u64,
    kernel: u64,
    user: u64,
    captured_at: Instant,
    last_ratio: f64,
}

/// Thread-safe sampler for instantaneous CPU utilization via `GetSystemTimes`.
/// First sample measures a ~120ms window; subsequent calls reuse the cached baseline in 0ms.
#[derive(Default)]
pub struct CpuSampler {
    state: Mutex<Option<CpuSample>>,
}

impl CpuSampler {
    pub fn sample_ratio(&self) -> f64 {
        let now_times = match read_system_times() {
            Some(t) => t,
            None => return 0.0,
        };

        if let Ok(mut guard) = self.state.lock()
            && let Some(prev) = *guard
        {
            let elapsed = prev.captured_at.elapsed();
            if elapsed < Duration::from_millis(40) {
                return prev.last_ratio;
            }
            let ratio = compute_cpu_ratio(prev, now_times);
            *guard = Some(CpuSample {
                idle: now_times.0,
                kernel: now_times.1,
                user: now_times.2,
                captured_at: Instant::now(),
                last_ratio: ratio,
            });
            return ratio;
        }

        // Cold first call: wait a short window outside the lock so concurrent callers aren't blocked.
        std::thread::sleep(Duration::from_millis(120));
        let second = match read_system_times() {
            Some(t) => t,
            None => return 0.0,
        };
        let baseline = CpuSample {
            idle: now_times.0,
            kernel: now_times.1,
            user: now_times.2,
            captured_at: Instant::now(),
            last_ratio: 0.0,
        };
        let ratio = compute_cpu_ratio(baseline, second);
        if let Ok(mut guard) = self.state.lock() {
            *guard = Some(CpuSample {
                idle: second.0,
                kernel: second.1,
                user: second.2,
                captured_at: Instant::now(),
                last_ratio: ratio,
            });
        }
        ratio
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_system_times() -> Option<(u64, u64, u64)> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let ok = unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) };
    if ok.is_err() {
        return None;
    }
    Some((
        filetime_to_u64(idle),
        filetime_to_u64(kernel),
        filetime_to_u64(user),
    ))
}

fn compute_cpu_ratio(prev: CpuSample, curr: (u64, u64, u64)) -> f64 {
    let d_idle = curr.0.saturating_sub(prev.idle);
    let d_kernel = curr.1.saturating_sub(prev.kernel);
    let d_user = curr.2.saturating_sub(prev.user);
    // Win32 GetSystemTimes kernel time includes idle time.
    let total = d_kernel.saturating_add(d_user);
    if total == 0 {
        return 0.0;
    }
    let active = total.saturating_sub(d_idle);
    let raw = (active as f64 / total as f64).clamp(0.0, 1.0);
    (raw * 10_000.0).round() / 10_000.0
}

pub fn collect_host_facts(cpu_sampler: &CpuSampler) -> Result<HostFacts, S2Error> {
    let hostname = read_hostname();
    let (os_version, kernel_build) = read_os_version_and_build();
    let cpu_brand = read_cpu_brand();
    let logical_cpus = read_logical_cpu_count();
    let physical_cores = read_physical_core_count().unwrap_or(logical_cpus).max(1);
    let uptime_secs = unsafe { GetTickCount64() } / 1000;
    let cpu_usage_ratio = cpu_sampler.sample_ratio();

    Ok(HostFacts {
        hostname,
        os_family: "windows".into(),
        os_version,
        kernel_build,
        arch: std::env::consts::ARCH.into(),
        cpu_brand,
        physical_cores,
        logical_cpus,
        cpu_usage_ratio,
        uptime_secs,
    })
}

pub(crate) fn read_hostname() -> String {
    let mut len: u32 = 0;
    let _ = unsafe { GetComputerNameExW(ComputerNameDnsHostname, None, &mut len) };
    if len > 0 {
        let mut buf = vec![0u16; len as usize];
        let ok = unsafe {
            GetComputerNameExW(
                ComputerNameDnsHostname,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
            )
        };
        if ok.is_ok() {
            let name = from_wide_slice(&buf[..(len as usize).min(buf.len())]);
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".into())
}

fn read_os_version_and_build() -> (String, String) {
    const CV_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let raw_product = read_reg_string(HKEY_LOCAL_MACHINE, CV_KEY, "ProductName")
        .unwrap_or_else(|| "Windows".into());
    let build_str = read_reg_string(HKEY_LOCAL_MACHINE, CV_KEY, "CurrentBuildNumber")
        .or_else(|| read_reg_string(HKEY_LOCAL_MACHINE, CV_KEY, "CurrentBuild"))
        .unwrap_or_else(|| "0".into());
    let display_version = read_reg_string(HKEY_LOCAL_MACHINE, CV_KEY, "DisplayVersion")
        .or_else(|| read_reg_string(HKEY_LOCAL_MACHINE, CV_KEY, "ReleaseId"))
        .unwrap_or_default();
    let ubr = read_reg_u32(HKEY_LOCAL_MACHINE, CV_KEY, "UBR");

    let build_num: u32 = build_str.trim().parse().unwrap_or(0);
    let mut product = raw_product.trim().to_owned();
    if build_num >= 22_000 && product.contains("Windows 10") {
        product = product.replacen("Windows 10", "Windows 11", 1);
    }

    let os_version =
        if !display_version.trim().is_empty() && !product.contains(display_version.trim()) {
            format!("{} {}", product, display_version.trim())
        } else {
            product
        };

    let kernel_build = match ubr {
        Some(rev) if !build_str.trim().is_empty() => format!("{}.{}", build_str.trim(), rev),
        _ => build_str.trim().to_owned(),
    };

    (os_version, kernel_build)
}

fn read_cpu_brand() -> String {
    const CPU0_KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    read_reg_string(HKEY_LOCAL_MACHINE, CPU0_KEY, "ProcessorNameString")
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{} CPU", std::env::consts::ARCH))
}

fn read_logical_cpu_count() -> u32 {
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    if count > 0 {
        return count;
    }
    let mut info = SYSTEM_INFO::default();
    unsafe { GetSystemInfo(&mut info) };
    info.dwNumberOfProcessors.max(1)
}

fn read_physical_core_count() -> Option<u32> {
    let mut byte_len: u32 = 0;
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut byte_len) };
    if byte_len == 0 {
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    let ok = unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            Some(
                buf.as_mut_ptr()
                    .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
            ),
            &mut byte_len,
        )
    };
    if ok.is_err() {
        return None;
    }

    let mut cores: u32 = 0;
    let mut offset: usize = 0;
    let limit = (byte_len as usize).min(buf.len());
    let rel_off = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Relationship);
    let size_off = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Size);

    while offset + size_off + 4 <= limit {
        let rel = i32::from_ne_bytes(
            buf[offset + rel_off..offset + rel_off + 4]
                .try_into()
                .unwrap_or([0; 4]),
        );
        let rec_size = u32::from_ne_bytes(
            buf[offset + size_off..offset + size_off + 4]
                .try_into()
                .unwrap_or([0; 4]),
        ) as usize;
        if rec_size == 0 || offset + rec_size > limit {
            break;
        }
        if rel == RelationProcessorCore.0 {
            cores += 1;
        }
        offset += rec_size;
    }

    (cores > 0).then_some(cores)
}
