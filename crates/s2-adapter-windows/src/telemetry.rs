use s2_spec::{DiagnosticReading as Row, PowerTelemetry};
use std::{
    env,
    path::PathBuf,
    time::{Duration, Instant},
};

fn status(t: &mut PowerTelemetry, ac: u8, flag: u8, percent: u8, seconds: u32) {
    t.external_online = match ac { 0 => Some(false), 1 => Some(true), _ => None };
    t.source = match ac {
        0 => Some("battery".into()),
        1 => Some("external".into()),
        _ => None,
    };
    if flag == 255 {
        return;
    }
    let present = flag & 128 == 0;
    t.battery_present = Some(present);
    t.battery_critical = present.then_some(flag & 4 != 0);
    if !present {
        t.battery_count = Some(0);
        if ac == 0 {
            t.source = None
        }
        return;
    }
    if percent <= 100 {
        t.battery_percent = Some(percent as f64)
    }
    if flag & 8 != 0 {
        t.battery_state = Some("charging".into());
    } else if ac == 0 {
        t.battery_state = Some("discharging".into());
        if seconds != u32::MAX {
            t.time_remaining_minutes = Some(u64::from(seconds) / 60)
        }
    } else if percent == 100 {
        t.battery_state = Some("full".into());
    }
}
pub fn snapshot() -> (PowerTelemetry, Option<Vec<s2_spec::BatteryReading>>) {
    let mut t = ffi::power();
    let rows = if t.battery_present == Some(false) {
        Some(Vec::new())
    } else {
        crate::battery_ffi::inventory().filter(|rows| !rows.is_empty())
    };
    if let Some(packs) = &rows {
        s2_engine::battery::enrich(&mut t, packs);
    }
    if t.battery_present == Some(true) { t.battery_supported = Some(true); }
    (t, rows)
}

pub fn power() -> PowerTelemetry { snapshot().0 }
pub fn batteries() -> Option<Vec<s2_spec::BatteryReading>> { snapshot().1 }

// WDDM documents tenths of a degree. Some drivers return implausible
// limits in those units. Never guess a different scale or use the live
// temperature as a lower bound (a real critical reading must still trip).
fn gpu_limit(raw: u32) -> Option<f64> {
    (300..=1600).contains(&raw).then(|| f64::from(raw) / 10.0)
}

#[test]
fn gpu_limits_must_be_plausible_in_declared_units() {
    assert_eq!(gpu_limit(110), None);
    assert_eq!(gpu_limit(0), None);
    assert_eq!(gpu_limit(u32::MAX), None);
    assert_eq!(gpu_limit(950), Some(95.));
    let reading = s2_spec::ThermalReading::sample(
        "gpu",
        "gpu-0",
        "windows/wddm",
        33.,
        gpu_limit(0),
        gpu_limit(110),
        None,
    )
    .unwrap();
    assert_eq!(reading.state, "observed");
    let hot = s2_spec::ThermalReading::sample(
        "gpu",
        "gpu-0",
        "windows/wddm",
        99.,
        None,
        gpu_limit(950),
        None,
    )
    .unwrap();
    assert_eq!(hot.state, "critical");
}

mod ffi {
    use super::*;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::System::Power::{
        GetPwrCapabilities, GetSystemPowerStatus, IsPwrHibernateAllowed, IsPwrSuspendAllowed,
        PowerGetActiveScheme, PowerReadFriendlyName, SYSTEM_POWER_CAPABILITIES,
        SYSTEM_POWER_STATUS,
    };

    pub(super) fn gpu_thermal(gpu: &crate::memory::DxgiGpuInfo) -> Option<s2_spec::ThermalReading> {
        use windows::Wdk::Graphics::Direct3D::*;
        use windows::Win32::Foundation::LUID;
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: LUID {
                LowPart: gpu.luid_low,
                HighPart: gpu.luid_high,
            },
            hAdapter: 0,
        };
        // SAFETY: open takes a valid LUID and writes the adapter handle. Both queries
        // receive the matching initialized WDDM record and its exact byte size.
        // Close once on every successful open, even if either query fails.
        let mut data = D3DKMT_ADAPTER_PERFDATA::default();
        let mut caps = D3DKMT_ADAPTER_PERFDATACAPS::default();
        let (sample, limits) = unsafe {
            D3DKMTOpenAdapterFromLuid(&mut open).ok().ok()?;
            let sample = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
                hAdapter: open.hAdapter,
                Type: KMTQAITYPE_ADAPTERPERFDATA,
                pPrivateDriverData: std::ptr::addr_of_mut!(data).cast(),
                PrivateDriverDataSize: std::mem::size_of_val(&data) as u32,
            });
            let limits = D3DKMTQueryAdapterInfo(&mut D3DKMT_QUERYADAPTERINFO {
                hAdapter: open.hAdapter,
                Type: KMTQAITYPE_ADAPTERPERFDATA_CAPS,
                pPrivateDriverData: std::ptr::addr_of_mut!(caps).cast(),
                PrivateDriverDataSize: std::mem::size_of_val(&caps) as u32,
            });
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                hAdapter: open.hAdapter,
            });
            (sample, limits)
        };
        sample.ok().ok()?;
        s2_spec::ThermalReading::sample(
            "gpu",
            &format!("gpu-{}", gpu.index),
            "windows/wddm",
            f64::from(data.Temperature) / 10.0,
            limits
                .is_ok()
                .then(|| gpu_limit(caps.TemperatureWarning))
                .flatten(),
            limits
                .is_ok()
                .then(|| gpu_limit(caps.TemperatureMax))
                .flatten(),
            None,
        )
    }

    fn scheme() -> Option<String> {
        let mut guid = std::ptr::null_mut();
        // SAFETY: PowerGetActiveScheme initializes a LocalFree-owned GUID on success.
        if unsafe { PowerGetActiveScheme(None, &mut guid) }.is_err() || guid.is_null() {
            return None;
        }
        let mut buffer = [0u16; 512];
        let mut size = std::mem::size_of_val(&buffer) as u32;
        // SAFETY: the GUID remains valid until LocalFree. The output is a writable
        // UTF-16 buffer with its exact capacity expressed in bytes.
        let result = unsafe {
            PowerReadFriendlyName(
                None,
                Some(guid),
                None,
                None,
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
            )
        };
        // SAFETY: this is the sole release of the GUID allocated above.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(guid.cast())));
        }
        if result.is_err() {
            return None;
        }
        let n = buffer.iter().position(|v| *v == 0)?;
        (n > 0).then(|| String::from_utf16_lossy(&buffer[..n]))
    }

    pub(super) fn power() -> PowerTelemetry {
        let mut t = PowerTelemetry {
            backend: "windows/powrprof".into(),
            plan: scheme(),
            ..Default::default()
        };
        let mut st = SYSTEM_POWER_STATUS::default();
        let mut caps = SYSTEM_POWER_CAPABILITIES::default();
        // SAFETY: status and capability calls take writable, correctly typed
        // stack records. The two permission queries take no arguments.
        unsafe {
            if GetSystemPowerStatus(&mut st).is_ok() {
                status(
                    &mut t,
                    st.ACLineStatus,
                    st.BatteryFlag,
                    st.BatteryLifePercent,
                    st.BatteryLifeTime,
                );
            }
            if GetPwrCapabilities(&mut caps) {
                t.sleep_states = Some(
                    [
                        (caps.AoAc, "S0ix"),
                        (caps.SystemS1, "S1"),
                        (caps.SystemS2, "S2"),
                        (caps.SystemS3, "S3"),
                        (caps.SystemS4, "S4"),
                    ]
                    .into_iter()
                    .filter_map(|(yes, state)| yes.then_some(state))
                    .collect::<Vec<_>>()
                    .join(" "),
                );
                t.hibernate_available =
                    Some(caps.SystemS4 && caps.HiberFilePresent && IsPwrHibernateAllowed());
            }
            t.suspend_available = Some(IsPwrSuspendAllowed());
        }
        t
    }
}

pub fn thermal() -> Vec<s2_spec::ThermalReading> {
    crate::memory::enumerate_dxgi_gpus()
        .iter()
        .filter_map(ffi::gpu_thermal)
        .collect()
}

pub fn diagnostics() -> Vec<Row> {
    let mut rows = Vec::new();
    let Some(program) = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .iter()
        .filter_map(env::var_os)
        .map(|dir| PathBuf::from(dir).join("smartmontools/bin/smartctl.exe"))
        .find(|p| p.is_file())
    else {
        return rows;
    };
    let end = Instant::now() + Duration::from_millis(2300);
    let probe = |args: &[&str]| {
        let timeout = end
            .checked_duration_since(Instant::now())?
            .min(Duration::from_millis(750));
        crate::packages::smart_json(&program, args, timeout)
    };
    let scan = probe(&["--scan", "-j"]).unwrap_or_default();
    let Some(disks) = scan["devices"].as_array() else {
        return vec![Row::status(
            "storage",
            "host",
            "smart_scan",
            "unavailable",
            "smartctl",
        )];
    };
    for disk in disks.iter().take(16) {
        let Some(path) = disk["name"].as_str() else {
            continue;
        };
        let Some(id) = path.strip_prefix("/dev/") else {
            continue;
        };
        if !id.bytes().all(|c| c.is_ascii_alphanumeric()) || !id.starts_with("sd") {
            continue;
        }
        let args = if disk["type"] == "nvme" {
            vec!["-j", "-H", "-A", path]
        } else {
            vec!["-n", "standby", "-j", "-H", "-A", path]
        };
        s2_engine::diagnostics::smart(id, &probe(&args).unwrap_or_default(), &mut rows);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_battery_and_unknown_estimates_are_distinct() {
        let mut t = PowerTelemetry::default();
        status(&mut t, 255, 255, 255, u32::MAX);
        assert_eq!(t.battery_present, None);
        status(&mut t, 1, 128, 255, u32::MAX);
        assert_eq!(t.battery_present, Some(false));
        assert_eq!(t.battery_percent, None);
        let mut t = PowerTelemetry::default();
        status(&mut t, 0, 1, 55, 7200);
        assert_eq!(t.time_remaining_minutes, Some(120));
    }
}
pub fn power_inhibitors() -> Option<Vec<s2_spec::PowerInhibitor>> {
    parse_requests(&crate::packages::power_output(
        "powercfg.exe",
        &["/requests"],
    )?)
}

fn parse_requests(text: &str) -> Option<Vec<s2_spec::PowerInhibitor>> {
    let mut rows = Vec::new();
    let mut section = None;
    let mut system_seen = false;
    let mut system_answer = false;
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(header) = line.strip_suffix(':') {
            section = match header {
                "SYSTEM" => {
                    system_seen = true;
                    Some("idle_sleep")
                }
                "AWAYMODE" => Some("away_mode"),
                "DISPLAY" => Some("display"),
                "EXECUTION" => Some("execution"),
                "PERFBOOST" => Some("performance"),
                "ACTIVELOCKSCREEN" => Some("lock_screen"),
                _ => None,
            };
            continue;
        }
        let Some(scope) = section else { continue };
        if line == "None." || line == "None" {
            system_answer |= scope == "idle_sleep";
            continue;
        }
        let Some((kind, _)) = line.strip_prefix('[').and_then(|s| s.split_once(']')) else {
            continue;
        };
        let holder = match kind {
            "PROCESS" => "process",
            "DRIVER" => "driver",
            "SERVICE" => "service",
            _ => "other",
        };
        system_answer |= scope == "idle_sleep";
        rows.push(s2_spec::PowerInhibitor::new(
            scope, "request", holder, "powercfg",
        ));
    }
    (system_seen && system_answer).then_some(rows)
}

pub fn power_history() -> Option<Vec<s2_spec::PowerEvent>> {
    let xml = crate::packages::power_output(
        "wevtutil.exe",
        &[
            "qe",
            "System",
            "/q:*[System[(Provider[@Name='Microsoft-Windows-Kernel-General'] and (EventID=12 or EventID=13)) or (Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) or (Provider[@Name='User32'] and EventID=1074)]]",
            "/c:16",
            "/rd:true",
            "/f:xml",
            "/e:events",
        ],
    )?;
    let rows: Vec<_> = xml
        .split("<System>")
        .skip(1)
        .filter_map(event_row)
        .take(16)
        .collect();
    (!rows.is_empty()).then_some(rows)
}

// Only take the system header. EventData may contain usernames, paths or comments.
fn event_row(xml: &str) -> Option<s2_spec::PowerEvent> {
    let header = xml.split_once("</System>")?.0;
    let id = header
        .split_once("<EventID")?
        .1
        .split_once('>')?
        .1
        .split_once("</EventID>")?
        .0;
    let (event, evidence) = match id {
        "12" => ("boot", "kernel_general_12"),
        "13" => ("shutdown_started", "kernel_general_13"),
        "41" => ("unexpected_restart", "kernel_power_41"),
        "1074" => ("shutdown_requested", "user32_1074"),
        _ => return None,
    };
    let attr = header.split_once("<TimeCreated SystemTime=")?.1;
    let quote = attr.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let at = attr[1..].split_once(quote)?.0;
    if !(20..=32).contains(&at.len())
        || !at.ends_with('Z')
        || !at
            .bytes()
            .all(|b| b.is_ascii_digit() || b"-T:.Z".contains(&b))
    {
        return None;
    }
    Some(s2_spec::PowerEvent::new(
        event,
        at,
        evidence,
        "windows/system",
    ))
}

#[test]
fn requests_redact_paths_and_handle_unknown_output() {
    let rows = parse_requests(
        "DISPLAY:\nNone.\nSYSTEM:\n[PROCESS] private.exe\nPlaying audio\nAWAYMODE:\nNone.",
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].holder, "process");
    assert_eq!(rows[0].scope, "idle_sleep");
    assert!(parse_requests("access denied").is_none());
    assert!(parse_requests("SYSTEM:\nNone.").unwrap().is_empty());
}
#[test]
fn windows_history_uses_system_header_only() {
    let row=event_row("<EventID Qualifiers='32768'>1074</EventID><TimeCreated SystemTime='2026-01-01T03:20:00.000Z'/></System><EventData>private</EventData>").unwrap();
    assert_eq!(row.event, "shutdown_requested");
    assert!(event_row("malformed").is_none());
}
