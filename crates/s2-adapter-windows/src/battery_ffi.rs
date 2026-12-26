//! Native battery class queries. No device paths or pack identifiers leave this module.
use s2_engine::battery::{minutes, percent};
use s2_spec::BatteryReading;
use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::*,
        Foundation::{CloseHandle, GENERIC_READ, HANDLE},
        Storage::FileSystem::*,
        System::{IO::DeviceIoControl, Power::*},
    },
    core::PCWSTR,
};

struct Pack(HANDLE);
impl Drop for Pack {
    fn drop(&mut self) {
        // SAFETY: this handle was opened by CreateFileW and belongs solely to Pack.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// The three battery control codes here have fixed-size integer-only inputs
// and outputs. Keep their typed buffers alive through each synchronous call.
macro_rules! query {
    ($h:expr,$code:expr,$input:expr,$out:ty) => {{
        let input = $input;
        let mut output = <$out>::default();
        let mut size = 0;
        // SAFETY: all invocations use the documented C-layout battery records or
        // u32. The initialized output has room for exactly the requested bytes.
        let ok = unsafe {
            DeviceIoControl(
                $h,
                $code,
                Some(std::ptr::addr_of!(input).cast()),
                std::mem::size_of_val(&input) as u32,
                Some(std::ptr::addr_of_mut!(output).cast()),
                std::mem::size_of_val(&output) as u32,
                Some(&mut size),
                None,
            )
        }
        .is_ok();
        (ok && size as usize == std::mem::size_of_val(&output)).then_some(output)
    }};
}

pub(super) fn inventory() -> Option<Vec<BatteryReading>> {
    let mut paths = vec![0u16; 32768];
    // SAFETY: present device list is written to a bounded, initialized UTF-16 buffer.
    if unsafe {
        CM_Get_Device_Interface_ListW(
            &GUID_DEVICE_BATTERY,
            PCWSTR::null(),
            &mut paths,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    } != CR_SUCCESS
    {
        return None;
    }
    let mut rows = Vec::new();
    for path in paths
        .split_inclusive(|x| *x == 0)
        .take_while(|p| p.len() > 1)
    {
        if path.last() != Some(&0) {
            return None;
        }
        // SAFETY: each path is a complete NUL-terminated entry from the local PnP manager.
        let handle = Pack(
            unsafe {
                CreateFileW(
                    PCWSTR(path.as_ptr()),
                    GENERIC_READ.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            }
            .ok()?,
        );
        let Some(tag) = query!(handle.0, IOCTL_BATTERY_QUERY_TAG, 0u32, u32).filter(|v| *v != 0)
        else {
            continue;
        };
        let info = |level| BATTERY_QUERY_INFORMATION {
            BatteryTag: tag,
            InformationLevel: level,
            AtRate: 0,
        };
        let data = query!(
            handle.0,
            IOCTL_BATTERY_QUERY_INFORMATION,
            info(BatteryInformation),
            BATTERY_INFORMATION
        )?;
        if data.Capabilities & BATTERY_SYSTEM_BATTERY == 0 {
            continue;
        }
        let status = query!(
            handle.0,
            IOCTL_BATTERY_QUERY_STATUS,
            BATTERY_WAIT_STATUS {
                BatteryTag: tag,
                ..Default::default()
            },
            BATTERY_STATUS
        )?;
        let temp = query!(
            handle.0,
            IOCTL_BATTERY_QUERY_INFORMATION,
            info(BatteryTemperature),
            u32
        )
        .filter(|v| (2000..4000).contains(v))
        .map(|v| (f64::from(v) - 2731.5) / 10.);
        let mut row = reading(rows.len(), data, status);
        row.temperature_c = temp;
        if row.state.as_deref() == Some("discharging")
            && let Some(t) = query!(
                handle.0,
                IOCTL_BATTERY_QUERY_INFORMATION,
                info(BatteryEstimatedTime),
                u32
            )
            .filter(|t| *t != BATTERY_UNKNOWN_TIME)
        {
            row.time_remaining_minutes = Some(u64::from(t) / 60);
        }
        rows.push(row);
    }
    Some(rows)
}
fn reading(i: usize, info: BATTERY_INFORMATION, status: BATTERY_STATUS) -> BatteryReading {
    let absolute = info.Capabilities & BATTERY_CAPACITY_RELATIVE == 0;
    let capacity = |n| (n != BATTERY_UNKNOWN_CAPACITY).then_some(f64::from(n));
    let now = capacity(status.Capacity);
    let full = capacity(info.FullChargedCapacity).filter(|v| *v > 0.);
    let design = capacity(info.DesignedCapacity).filter(|v| *v > 0.);
    let state = if status.PowerState & BATTERY_DISCHARGING != 0 {
        Some("discharging")
    } else if status.PowerState & BATTERY_CHARGING != 0 {
        Some("charging")
    } else if now.is_some() && now == full {
        Some("full")
    } else {
        None
    };
    let rate = (status.Rate != i32::MIN).then(|| f64::from(status.Rate.unsigned_abs()));
    let wh = |v: Option<f64>| v.filter(|_| absolute).map(|v| v / 1000.);
    BatteryReading {
        id: format!("battery-{i}"),
        backend: "windows/battery-class".into(),
        state: state.map(String::from),
        percent: percent(now, full),
        health_percent: percent(full, design),
        energy_wh: wh(now),
        full_wh: wh(full),
        design_wh: wh(design),
        watts: wh(rate),
        voltage_v: (!matches!(status.Voltage, 0 | BATTERY_UNKNOWN_VOLTAGE))
            .then(|| f64::from(status.Voltage) / 1000.),
        critical: Some(status.PowerState & BATTERY_CRITICAL != 0),
        cycle_count: (!matches!(info.CycleCount, 0 | u32::MAX))
            .then_some(u64::from(info.CycleCount)),
        time_remaining_minutes: if state == Some("discharging") {
            minutes(now, rate)
        } else {
            None
        },
        time_to_full_minutes: if state == Some("charging") {
            minutes(full.zip(now).map(|(f, n)| f - n), rate)
        } else {
            None
        },
        ..Default::default()
    }
}

#[test]
fn relative_capacity_and_unknown_rate_are_never_watts() {
    let mut info = BATTERY_INFORMATION {
        Capabilities: BATTERY_CAPACITY_RELATIVE,
        FullChargedCapacity: 40000,
        DesignedCapacity: 50000,
        ..Default::default()
    };
    let mut st = BATTERY_STATUS {
        Capacity: 20000,
        PowerState: BATTERY_DISCHARGING,
        Rate: i32::MIN,
        ..Default::default()
    };
    let r = reading(0, info, st);
    assert_eq!(
        (r.percent, r.health_percent, r.watts, r.full_wh),
        (Some(50.), Some(80.), None, None)
    );
    info.Capabilities = 0;
    st.Rate = -10000;
    let r = reading(0, info, st);
    assert_eq!((r.time_remaining_minutes, r.watts), (Some(120), Some(10.)));
}
