//! FreeBSD reads sysctl.conf.local after sysctl.conf during boot.
use s2_engine::{
    S2Error,
    power_policy::{self, Observation, Provider, Request, Settings},
};
use s2_spec::context::power::PowerPolicyReport;
use std::{fs, io::Write, os::unix::fs::MetadataExt, path::Path};

const LID: &str = "hw.acpi.lid_switch_state";
const BUTTON: &str = "hw.acpi.sleep_button_state";
const LOCAL: &str = "/etc/sysctl.conf.local";
const OVERLAY: &str = "# Managed by S2 power.policy\nhw.acpi.lid_switch_state=NONE\nhw.acpi.sleep_button_state=NONE\n";
const FILE: &str = "boot.sysctl.conf.local";
struct Acpi;
fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let out = crate::cmd::run_cmd_capture_bounded(cmd, args, crate::cmd::PROBE_TIMEOUT, 4096)?;
    if !out.success {
        return Err(format!("{cmd} rejected the power setting"));
    }
    Ok(out.stdout_string().trim().into())
}
fn overlay() -> Result<&'static str, String> {
    match fs::symlink_metadata(LOCAL) {
        Ok(meta)
            if meta.is_file()
                && meta.uid() == 0
                && meta.mode() & 0o022 == 0
                && meta.len() == OVERLAY.len() as u64
                && fs::read_to_string(LOCAL).is_ok_and(|text| text == OVERLAY) =>
        {
            Ok("managed")
        }
        Ok(_) => Ok("externally managed"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("absent"),
        Err(e) => Err(e.to_string()),
    }
}
impl Provider for Acpi {
    fn directory(&self) -> &'static Path {
        Path::new("/var/db/s2-power")
    }
    fn elevated(&self) -> bool {
        run("/usr/bin/id", &["-u"]).as_deref() == Ok("0")
    }
    fn observe(&self) -> Result<Observation, String> {
        let mut o = Observation {
            provider: "FreeBSD ACPI / sysctl".into(),
            scope: "acpi".into(),
            ..Default::default()
        };
        for key in [LID, BUTTON] {
            match run("sysctl", &["-n", key]) {
                Ok(v) => {
                    o.settings.insert(key.into(), v);
                    o.desired.insert(key.into(), "NONE".into());
                }
                Err(_) => {
                    o.settings.insert(key.into(), "unavailable".into());
                    o.blockers.push(format!("No ACPI support for {key}"));
                }
            }
        }
        let state = overlay()?;
        if state == "externally managed" {
            o.blockers.push(format!(
                "{LOCAL} belongs to the administrator. S² will not overwrite it."
            ))
        }
        o.settings.insert(FILE.into(), state.into());
        o.desired.insert(FILE.into(), "managed".into());
        o.settings.insert(
            "manual_sleep".into(),
            "available separately through acpiconf".into(),
        );
        o.settings
            .insert("desktop.ac_battery_timers".into(), "unknown".into());
        o.warnings.push("ACPI controls lid and sleep-button events. Desktop idle timers and manual suspend remain independent.".into());
        Ok(o)
    }
    fn configure(&self, t: &Settings) -> Result<(), String> {
        match (overlay()?, t[FILE].as_str()) {
            ("absent", "managed") => {
                let mut f = fs::File::create_new(LOCAL).map_err(|e| e.to_string())?;
                if let Err(e) = f.write_all(OVERLAY.as_bytes()).and_then(|_| f.sync_all()) {
                    fs::remove_file(LOCAL).map_err(|e| e.to_string())?;
                    return Err(e.to_string());
                }
            }
            ("managed", "absent") => fs::remove_file(LOCAL).map_err(|e| e.to_string())?,
            ("absent", "absent") | ("managed", "managed") => {}
            _ => return Err("The sysctl overlay changed externally".into()),
        }
        for key in [LID, BUTTON] {
            if let Some(v) = t.get(key)
                && run("sysctl", &["-n", key])? != *v
            {
                run("sysctl", &[&format!("{key}={v}")])?;
            }
        }
        Ok(())
    }
}
pub(super) fn execute(request: Request) -> Result<PowerPolicyReport, S2Error> {
    power_policy::execute(&Acpi, request)
}
