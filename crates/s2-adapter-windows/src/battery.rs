use s2_spec::PowerTelemetry;

fn status(t: &mut PowerTelemetry, ac: u8, flag: u8, percent: u8, seconds: u32) {
    t.external_online = match ac {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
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
    if t.battery_present == Some(true) {
        t.battery_supported = Some(true);
    }
    (t, rows)
}

pub fn power() -> PowerTelemetry {
    snapshot().0
}
pub fn batteries() -> Option<Vec<s2_spec::BatteryReading>> {
    snapshot().1
}

mod ffi {
    use super::*;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::System::Power::{
        GetPwrCapabilities, GetSystemPowerStatus, IsPwrHibernateAllowed, IsPwrSuspendAllowed,
        PowerGetActiveScheme, PowerReadFriendlyName, SYSTEM_POWER_CAPABILITIES,
        SYSTEM_POWER_STATUS,
    };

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
