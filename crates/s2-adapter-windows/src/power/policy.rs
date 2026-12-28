//! Scoped to the active Windows power scheme. No registry editing or shell.
use s2_engine::{
    S2Error,
    power_policy::{self, Observation, Provider, Request, Settings},
};
use s2_spec::context::power::PowerPolicyReport;
use std::path::Path;
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        System::Power::*,
    },
    core::GUID,
};

const SLEEP: GUID = GUID::from_u128(0x238c9fa8_0aad_41ed_83f4_97be242c8f20);
const BUTTONS: GUID = GUID::from_u128(0x4f971e89_eebd_4455_a8de_9e59040e7347);
const ITEMS: [(&str, GUID, GUID); 5] = [
    (
        "idle_sleep_seconds",
        SLEEP,
        GUID::from_u128(0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da),
    ),
    (
        "unattended_sleep_seconds",
        SLEEP,
        GUID::from_u128(0x7bc4a2f9_d8fc_4469_b07b_33eb785aaca0),
    ),
    (
        "hibernate_seconds",
        SLEEP,
        GUID::from_u128(0x9d7815a6_7ee4_497e_8888_515a05f02364),
    ),
    (
        "lid_action",
        BUTTONS,
        GUID::from_u128(0x5ca83367_6e45_459f_a27b_476b1d01c936),
    ),
    (
        "sleep_button",
        BUTTONS,
        GUID::from_u128(0x96996bc0_ad50_47ec_923b_6f41874dd9eb),
    ),
];
fn active() -> Result<GUID, String> {
    let mut ptr = std::ptr::null_mut();
    // SAFETY: PowerGetActiveScheme returns one LocalAlloc GUID. Copy before freeing.
    unsafe {
        if PowerGetActiveScheme(None, &mut ptr).is_err() || ptr.is_null() {
            return Err("Active power scheme unavailable".into());
        }
        let id = *ptr;
        let _ = LocalFree(Some(HLOCAL(ptr.cast())));
        Ok(id)
    }
}
struct Plan(GUID);
impl Plan {
    fn read(&self, ac: bool, group: &GUID, key: &GUID) -> Option<u32> {
        let mut v = 0;
        // SAFETY: immutable GUIDs and a writable DWORD outlive the call.
        let code = unsafe {
            if ac {
                PowerReadACValueIndex(None, Some(&self.0), Some(group), Some(key), &mut v).0
            } else {
                PowerReadDCValueIndex(None, Some(&self.0), Some(group), Some(key), &mut v)
            }
        };
        (code == 0).then_some(v)
    }
}
impl Provider for Plan {
    fn directory(&self) -> &'static Path {
        Path::new(r"C:\Program Files\S2\PowerPolicy")
    }
    fn elevated(&self) -> bool {
        crate::identity::is_process_token_elevated()
    }
    fn observe(&self) -> Result<Observation, String> {
        if self.0 != active()? {
            return Err("The active power scheme changed".into());
        }
        let mut o = Observation {
            provider: "Windows Power Manager".into(),
            scope: format!("{:?}", self.0),
            ..Default::default()
        };
        o.settings.insert(
            "active_plan".into(),
            crate::battery::power()
                .plan
                .unwrap_or_else(|| o.scope.clone()),
        );
        o.settings.insert("manual_sleep".into(), "unchanged".into());
        for (kind, ac) in [("ac", true), ("battery", false)] {
            for (name, group, key) in ITEMS {
                let k = format!("{kind}.{name}");
                let Some(v) = self.read(ac, &group, &key) else {
                    o.settings.insert(k.clone(), "unavailable".into());
                    if name != "sleep_button" {
                        o.blockers.push(format!("Cannot read {k}"))
                    }
                    continue;
                };
                o.settings.insert(k.clone(), v.to_string());
                if name != "sleep_button" {
                    o.desired.insert(k, "0".into());
                }
            }
        }
        o.warnings.push("Times are seconds. 0 disables a timer. Lid and sleep button values are 0 ignore, 1 sleep, 2 hibernate, 3 shut down. Only this plan is managed.".into());
        Ok(o)
    }
    fn configure(&self, target: &Settings) -> Result<(), String> {
        if active()? != self.0 {
            return Err("Return to the saved power scheme".into());
        }
        for (kind, ac) in [("ac", true), ("battery", false)] {
            for (name, group, key) in ITEMS {
                let k = format!("{kind}.{name}");
                let Some(v) = target.get(&k) else { continue };
                let v = v
                    .parse::<u32>()
                    .map_err(|_| "Invalid Windows power index")?;
                if self.read(ac, &group, &key) == Some(v) {
                    continue;
                }
                // SAFETY: all pointers reference live GUID values, with no retained buffers.
                let code = unsafe {
                    if ac {
                        PowerWriteACValueIndex(None, &self.0, Some(&group), Some(&key), v).0
                    } else {
                        PowerWriteDCValueIndex(None, &self.0, Some(&group), Some(&key), v)
                    }
                };
                if code != 0 {
                    return Err(format!("Windows rejected {k} ({code})"));
                }
            }
        }
        if active()? != self.0 {
            return Err("Power scheme changed during apply".into());
        }
        // SAFETY: the active scheme GUID is valid for the call.
        if unsafe { PowerSetActiveScheme(None, Some(&self.0)) }.is_err() {
            return Err("Power scheme activation failed".into());
        }
        Ok(())
    }
}
pub(super) fn execute(request: Request) -> Result<PowerPolicyReport, S2Error> {
    power_policy::execute(&Plan(active().map_err(S2Error::Adapter)?), request)
}
