use crate::namespaces::run_cmd_capture_bounded_with_env;
use s2_spec::{DiagnosticReading as Row, PowerTelemetry};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) fn read(path: impl AsRef<Path>) -> Option<String> {
    let v = fs::read_to_string(path).ok()?.trim().to_owned();
    (!v.is_empty()).then_some(v)
}
fn number(path: PathBuf) -> Option<f64> {
    read(path)?.parse::<u64>().ok().map(|v| v as f64)
}
pub(super) fn dirs(root: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}
fn tool(name: &str) -> Option<PathBuf> {
    [
        "/usr/bin",
        "/usr/sbin",
        "/bin",
        "/sbin",
        "/run/current-system/sw/bin",
        "/nix/var/nix/profiles/default/bin",
    ]
    .iter()
    .map(|p| Path::new(p).join(name))
    .find(|p| p.is_file())
}
pub(super) fn command(name: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let program = tool(name)?;
    let out = run_cmd_capture_bounded_with_env(
        program.to_str()?,
        args,
        &[("LC_ALL", "C"), ("TZ", "UTC")],
        timeout,
        256 * 1024,
    )
    .ok()?;
    // smartctl encodes the drive's health in exit status bits.
    if (!out.success && name != "smartctl") || out.stdout.len() >= 256 * 1024 {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}
fn available(method: &str) -> Option<bool> {
    let text = command(
        "busctl",
        &[
            "--system",
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            method,
        ],
        Duration::from_millis(300),
    )?;
    match text.trim() {
        "s \"yes\"" => Some(true),
        "s \"na\"" | "s \"no\"" => Some(false),
        _ => None,
    }
}
fn pack(path: &Path, index: usize) -> s2_spec::BatteryReading {
    use s2_engine::battery::{minutes, percent};
    let n = |key: &str| number(path.join(key));
    let voltage_v = n("voltage_now").map(|v| v / 1e6).filter(|v| *v > 0.);
    let nominal = n("voltage_min_design").map(|v| v / 1e6).filter(|v| *v > 0.);
    let energy = |key: &str, charge: &str| {
        n(key)
            .or_else(|| Some(n(charge)? * nominal?))
            .map(|v| v / 1e6)
    };
    let energy_wh = energy("energy_now", "charge_now");
    let full_wh = energy("energy_full", "charge_full");
    let design_wh = energy("energy_full_design", "charge_full_design");
    let amps = read(path.join("current_now"))
        .and_then(|v| v.parse::<i64>().ok())
        .map(|v| v.unsigned_abs() as f64 / 1e6);
    let watts = n("power_now")
        .map(|p| p / 1e6)
        .or_else(|| Some(amps? * voltage_v?));
    let state = read(path.join("status")).map(|s| s.to_ascii_lowercase());
    let mut row = s2_spec::BatteryReading {
        id: format!("battery-{index}"),
        backend: "linux/sysfs".into(),
        percent: n("capacity")
            .filter(|v| *v <= 100.)
            .or_else(|| percent(energy_wh, full_wh))
            .or_else(|| percent(n("charge_now"), n("charge_full"))),
        health_percent: percent(full_wh, design_wh)
            .or_else(|| percent(n("charge_full"), n("charge_full_design"))),
        energy_wh,
        full_wh,
        design_wh,
        voltage_v,
        watts,
        cycle_count: read(path.join("cycle_count")).and_then(|v| v.parse().ok()),
        temperature_c: read(path.join("temp"))
            .and_then(|v| v.parse::<i32>().ok())
            .map(|v| f64::from(v) / 10.),
        critical: match read(path.join("capacity_level")).as_deref() {
            Some("Critical") => Some(true),
            Some("Low" | "Normal" | "High" | "Full") => Some(false),
            _ => None,
        },
        state,
        ..Default::default()
    };
    let direct = |key: &str| n(key).filter(|s| *s > 0.).map(|s| (s / 60.).floor() as u64);
    let charge = |key: &str| n(key).map(|v| v / 1e6);
    match row.state.as_deref() {
        Some("discharging") => {
            row.time_remaining_minutes = direct("time_to_empty_now")
                .or_else(|| minutes(energy_wh, watts))
                .or_else(|| minutes(charge("charge_now"), amps))
        }
        Some("charging") => {
            row.time_to_full_minutes = direct("time_to_full_now")
                .or_else(|| minutes(full_wh.zip(energy_wh).map(|(f, n)| f - n), watts))
                .or_else(|| {
                    minutes(
                        charge("charge_full")
                            .zip(charge("charge_now"))
                            .map(|(f, n)| f - n),
                        amps,
                    )
                })
        }
        _ => {}
    }
    row
}

fn inventory(root: &Path, t: &mut PowerTelemetry) -> Option<Vec<s2_spec::BatteryReading>> {
    let mut paths = fs::read_dir(root)
        .ok()?
        .map(|e| e.map(|v| v.path()))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    paths.sort();
    let mut packs = Vec::new();
    let mut missing = false;
    let mut slots=0;
    let mut offline=false;
    for p in paths {
        if read(p.join("scope")).as_deref() == Some("Device") { continue; }
        match read(p.join("type")).as_deref() {
            Some("Battery") => {
                let slot=slots;
                slots+=1;
                let present=read(p.join("present"));
                if present.as_deref()==Some("0"){continue;}
                let row=pack(&p,slot);
                let measured=row.percent.is_some() || row.energy_wh.is_some() ||
                    matches!(row.state.as_deref(), Some("charging"|"discharging"|"full"));
                if (present.as_deref()!=Some("1") && !measured) || !p.exists() || read(p.join("present"))!=present {
                    missing=true;
                    continue;
                }
                packs.push(row);
            }
            Some("Mains" | "USB" | "USB_C" | "USB_PD" | "Wireless") => {
                match read(p.join("online")).as_deref(){
                   Some("1") => { t.external_online=Some(true); t.source=Some("external".into()); }
                   Some("0")=>offline=true,
                   _=>missing=true,
                }
            }
            None=>missing=true,
            _=>{}
        }
    }
    if offline && !missing {t.external_online.get_or_insert(false);}
    if slots>0{t.battery_supported=Some(true);}
    if !packs.is_empty(){ t.battery_present=Some(true); }
    if missing {
        if packs.iter().any(|p|p.critical==Some(true)){t.battery_critical=Some(true);}
        return (!packs.is_empty()).then_some(packs);
    }
    if slots>0 {
        t.battery_present=Some(!packs.is_empty());
        t.battery_count=Some(packs.len() as u64);
    }
    s2_engine::battery::enrich(t,&packs);
    Some(packs)
}
pub fn batteries() -> Option<Vec<s2_spec::BatteryReading>> {
    inventory(Path::new("/sys/class/power_supply"), &mut PowerTelemetry::default())
}
pub fn power() -> PowerTelemetry {snapshot().0}
pub fn snapshot() -> (PowerTelemetry,Option<Vec<s2_spec::BatteryReading>>) {
    let mut t = PowerTelemetry {
        backend: "linux/sysfs".into(),
        sleep_states: read("/sys/power/state"),
        governor: read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
        plan: read("/sys/firmware/acpi/platform_profile"),
        ..Default::default()
    };
    if let Some(profile) = command("powerprofilesctl", &["get"], Duration::from_millis(350))
        && matches!(profile.trim(), "balanced" | "power-saver" | "performance")
    {
        t.plan = Some(profile.trim().into());
    }
    let rows=inventory(Path::new("/sys/class/power_supply"), &mut t);
    topology(Path::new("/sys/bus/acpi/devices"), &mut t);
    t.suspend_available = available("CanSuspend");
    t.hibernate_available = available("CanHibernate");
    if t.suspend_available.is_some() || t.hibernate_available.is_some() {
        t.backend.push_str("+logind")
    }
    (t,rows)
}

// Reading ACPI status can execute firmware methods with controller writes.
// Inspect only directory names and the driver's symlink. Missing binding is
// inconclusive even on boards shipping several battery definitions.
fn topology(root: &Path, t: &mut PowerTelemetry) {
    let Ok(entries)=fs::read_dir(root) else { return };
    let mut links=Vec::new();
    for item in entries {
        let Ok(item)=item else {return};
        if item.file_name().to_string_lossy().starts_with("PNP0C0A:"){
            links.push(fs::read_link(item.path().join("driver")));
        }
    }
    driver_evidence(links,t);
}

fn driver_evidence(links:Vec<std::io::Result<PathBuf>>,t:&mut PowerTelemetry){
    let nodes=links.len() as u64;
    let mut bound=0;
    let mut complete=true;
    for link in links {
        match link {
            Ok(d) if d.file_name().is_some_and(|n|n=="battery") => bound+=1,
            Err(e) if e.kind()!=std::io::ErrorKind::NotFound => complete=false,
            _=>{}
        }
    }
    t.battery_firmware_nodes=Some(nodes);
    if complete {t.battery_bound_drivers=Some(bound);}
    if bound>0{t.battery_supported=Some(true);}
}

fn slot_signal(log:&str, now:u64)->Option<s2_spec::HistoricalSignal>{
    let mut latest=None;
    let mut slot=None;
    for line in log.lines(){
        let Some((header,rest))=line.split_once("ACPI: battery: Slot [") else {continue};
        let (id,text)=rest.split_once("] ")?;
        if id.is_empty() || slot.is_some_and(|old|old!=id){return None}
        slot=Some(id);
        let state=match text.trim(){
            "(battery absent)"=>"absent",
            "(battery present)"=>"present",
            _=>return None,
        };
        let (sec,frac)=header.split_whitespace().next()?.split_once('.')?;
        let at=sec.parse::<u64>().ok()?.checked_mul(1000)?.checked_add(frac.get(..3)?.parse::<u64>().ok()?)?;
        if at==0 || at>now{return None}
        if latest.as_ref().is_none_or(|s:&s2_spec::HistoricalSignal|s.observed_at_ms<at){
            latest=Some(s2_spec::HistoricalSignal {state:state.into(),source:"linux/kernel.current_boot".into(),observed_at_ms:at});
        }
    }
    latest
}

pub fn last_battery_presence()->Option<s2_spec::HistoricalSignal>{
    let log=command("journalctl",&["--boot=0","--dmesg","--no-pager","-o","short-unix","--grep=ACPI: battery: Slot","-n","16"],Duration::from_millis(700))?;
    let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
    slot_signal(&log,now)
}

#[cfg(test)]
mod evidence_tests{
    use super::*;
    #[test]
    fn declarations_are_not_hardware_and_boot_is_not_live(){
        let mut t=PowerTelemetry::default();
        driver_evidence((0..3).map(|_|Err(std::io::ErrorKind::NotFound.into())).collect(),&mut t);
        assert_eq!((t.battery_supported,t.battery_present,t.battery_firmware_nodes,t.battery_bound_drivers),(None,None,Some(3),Some(0)));
        assert_eq!(t.support_basis(),"firmware_only");
        driver_evidence(vec![Ok(PathBuf::from("../../drivers/battery"))],&mut t);
        assert_eq!((t.battery_supported,t.battery_present,t.support_basis()),(Some(true),None,"driver_bound"));
        let log="100.123456 kernel: ACPI: battery: Slot [BAT0] (battery absent)";
        let old=slot_signal(log,101000).unwrap();
        assert_eq!((old.state.as_str(),old.observed_at_ms),("absent",100123));
        assert!(slot_signal(log,99000).is_none());
        assert!(slot_signal(&format!("{log}\n{}",log.replace("BAT0","BAT1")),101000).is_none());
        assert!(slot_signal("garbage",101000).is_none());
    }
}

fn sensors(json: &Value, rows: &mut Vec<Row>) {
    for (chip, data) in json.as_object().into_iter().flatten() {
        for (label, group) in data.as_object().into_iter().flatten() {
            for (k, v) in group.as_object().into_iter().flatten() {
                let Some(value) = v.as_f64() else { continue };
                let Some(input) = k.strip_suffix("_input") else {
                    continue;
                };
                let (metric, unit) = match input.trim_end_matches(|c: char| c.is_ascii_digit()) {
                    "temp" => ("temperature", "°C"),
                    "fan" => ("fan_speed", "rpm"),
                    "power" => ("power", "W"),
                    "in" => ("voltage", "V"),
                    "curr" => ("current", "A"),
                    _ => continue,
                };
                if rows.len() >= 256 {
                    return;
                }
                rows.push(Row::reading(
                    "sensors",
                    &format!("{chip}/{label}"),
                    metric,
                    value,
                    unit,
                    "sensors",
                ));
            }
        }
    }
}
fn nvme(device: &str, json: &Value, rows: &mut Vec<Row>) {
    for (key, metric, unit) in [
        ("temperature", "temperature", "°C"),
        ("percent_used", "endurance_used", "%"),
        ("media_errors", "media_errors", "count"),
        ("avail_spare", "available_spare", "%"),
        ("critical_warning", "critical_warning", "bitmask"),
        ("power_on_hours", "power_on_hours", "h"),
    ] {
        if let Some(mut v) = json[key].as_f64() {
            if key == "temperature" {
                if v == 0.0 || v == 65535.0 {
                    continue;
                }
                v -= 273.15;
                v = (v * 100.0).round() / 100.0;
            }
            rows.push(Row::reading("storage", device, metric, v, unit, "nvme"));
        }
    }
}

pub fn diagnostics() -> Vec<Row> {
    let mut rows = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(2300);
    let probe = |name: &str, args: &[&str]| {
        let time = deadline.checked_duration_since(Instant::now())?;
        command(name, args, time.min(Duration::from_millis(800)))
    };
    let json = |name: &str, args: &[&str]| {
        probe(name, args).and_then(|s| serde_json::from_str::<Value>(&s).ok())
    };
    if let Some(j) = json("sensors", &["-j"]) {
        sensors(&j, &mut rows)
    }
    for zone in dirs("/sys/class/powercap") {
        if let (Some(name), Some(uj)) = (read(zone.join("name")), number(zone.join("energy_uj"))) {
            rows.push(Row::reading(
                "power",
                &name,
                "energy_counter",
                uj / 1e6,
                "J",
                "powercap",
            ));
        }
    }
    for disk in dirs("/sys/block") {
        let Some(name) = disk.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if read(disk.join("removable")).as_deref() != Some("0") {
            continue;
        }
        let Ok(path) = disk.join("device").canonicalize() else {
            continue;
        };
        let dev = format!("/dev/{name}");
        if !Path::new(&dev).exists() {
            continue;
        }
        if name.starts_with("sd")
            && path.iter().any(|s| s.to_string_lossy().starts_with("ata"))
            && tool("smartctl").is_some()
        {
            let j =
                json("smartctl", &["-n", "standby", "-j", "-H", "-A", &dev]).unwrap_or_default();
            s2_engine::diagnostics::smart(name, &j, &mut rows);
        } else if name.starts_with("nvme")
            && read(disk.join("device/transport")).as_deref() == Some("pcie")
            && tool("nvme").is_some()
        {
            if let Some(j) = json("nvme", &["smart-log", &dev, "-o", "json"]) {
                nvme(name, &j, &mut rows)
            } else {
                rows.push(Row::status(
                    "storage",
                    name,
                    "nvme_health",
                    "unavailable",
                    "nvme",
                ))
            }
        }
    }
    if tool("vainfo").is_some() {
        for dev in dirs("/dev/dri") {
            if let Some(name) = dev.file_name().and_then(|s| s.to_str())
                && name.starts_with("renderD")
            {
                let text = probe(
                    "vainfo",
                    &["--display", "drm", "--device", &dev.to_string_lossy()],
                )
                .unwrap_or_default();
                s2_engine::diagnostics::profiles(name, &text, &mut rows);
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn battery_estimates_respect_units_direction_and_missing_measurements() {
        let dir = std::env::temp_dir().join(format!(
            "s2-battery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let b = dir.join("BAT0");
        fs::create_dir_all(&b).unwrap();
        for (k, v) in [
            ("type", "Battery"),
            ("status", "Discharging"),
            ("energy_now", "24000000"),
            ("energy_full", "48000000"),
            ("energy_full_design", "60000000"),
            ("power_now", "12000000"),
        ] {
            fs::write(b.join(k), v).unwrap();
        }
        let check = || {
            let mut t = PowerTelemetry::default();
            let _ = inventory(&dir, &mut t);
            t
        };
        let t = check();
        assert_eq!(
            (
                t.battery_percent,
                t.battery_health_percent,
                t.time_remaining_minutes
            ),
            (Some(50.0), Some(80.0), Some(120))
        );
        fs::write(b.join("status"), "Charging").unwrap();
        assert_eq!(check().time_to_full_minutes, Some(120));
        assert_eq!(check().time_remaining_minutes, None);
        fs::write(b.join("power_now"), "0").unwrap();
        assert_eq!(check().time_to_full_minutes, None);
        fs::write(b.join("scope"), "Device").unwrap();
        assert_eq!(check().battery_present, None);
        fs::write(b.join("scope"),"System").unwrap();
        fs::write(b.join("present"),"0").unwrap();
        let empty=check();
        assert_eq!((empty.battery_supported,empty.battery_present,empty.battery_count),(Some(true),Some(false),Some(0)));
        fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn convert_nvme_kelvin_and_ignore_non_input_fields() {
        let mut rows = Vec::new();
        nvme("disk", &serde_json::json!({"temperature":323}), &mut rows);
        sensors(
            &serde_json::json!({"chip":{"CPU":{"temp1_input":35,"temp1_crit":90}}}),
            &mut rows,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].value, Some(49.85));
        assert_eq!(rows[1].value, Some(35.0));
    }
}
pub fn power_inhibitors() -> Option<Vec<s2_spec::PowerInhibitor>> {
    let json = command(
        "busctl",
        &[
            "--json=short",
            "--system",
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "ListInhibitors",
        ],
        Duration::from_millis(900),
    )?;
    parse_inhibitors(&serde_json::from_str(&json).ok()?)
}

fn parse_inhibitors(value: &Value) -> Option<Vec<s2_spec::PowerInhibitor>> {
    if value["type"] != "a(ssssuu)" {
        return None;
    }
    let mut rows = Vec::new();
    for lock in value["data"][0].as_array()? {
        // The name and reason are supplied by applications. Publish only known labels.
        let holder = match lock[1].as_str()? {
            name @ ("NetworkManager"
            | "ModemManager"
            | "UPower"
            | "Realtime Kit"
            | "Unattended Upgrades Shutdown"
            | "PowerDevil"
            | "GNOME Shell"
            | "bluetoothd"
            | "wpa_supplicant"
            | "gsd-power"
            | "gsd-media-keys"
            | "xfce4-power-manager"
            | "systemd-logind"
            | "power-profiles-daemon") => name,
            _ => "other",
        };
        let effect = match lock[3].as_str()? {
            s @ ("block" | "delay" | "block-weak") => s,
            _ => "unknown",
        };
        for scope in lock[0].as_str()?.split(':') {
            let scope = match scope {
                "sleep" | "idle" | "shutdown" => scope,
                // Handling a lid or power key replaces the default action. It
                // does not veto an explicit request to suspend.
                "handle-lid-switch"
                | "handle-suspend-key"
                | "handle-hibernate-key"
                | "handle-power-key"
                | "handle-reboot-key" => scope,
                _ => continue,
            };
            rows.push(s2_spec::PowerInhibitor::new(
                scope, effect, holder, "login1",
            ));
        }
    }
    Some(rows)
}

fn history_row(line: &str) -> Option<s2_spec::PowerEvent> {
    let mut parts = line.split_whitespace();
    let event = match (parts.next()?, parts.next()?, parts.next()?) {
        ("reboot", "system", "boot") => "boot",
        ("shutdown", "system", "down") => "shutdown",
        _ => return None,
    };
    let iso = parts.find(|s| s.as_bytes().get(10) == Some(&b'T'))?;
    let time = iso.get(..19)?;
    if !matches!(&iso[19..], "+0000" | "+00:00" | "Z")
        || !time.bytes().zip(b"0000-00-00T00:00:00").all(|(b, &p)| {
            if p == b'0' {
                b.is_ascii_digit()
            } else {
                b == p
            }
        })
    {
        return None;
    }
    let evidence = if event == "boot" && parts.any(|s| s == "crash") {
        "session_ended_uncleanly"
    } else {
        "recorded"
    };
    Some(s2_spec::PowerEvent::new(
        event,
        &format!("{time}Z"),
        evidence,
        "last",
    ))
}

fn recent_events(output: &str) -> Vec<s2_spec::PowerEvent> {
    // Some last implementations group a boot with the shutdown that ended
    // its session. Order by the UTC event time before applying any limit.
    let mut rows: Vec<_> = output.lines().filter_map(history_row).collect();
    rows.sort_by(|a, b| b.at_utc.cmp(&a.at_utc));
    rows.truncate(16);
    rows
}

pub fn power_history() -> Option<Vec<s2_spec::PowerEvent>> {
    if let Some(output) = command(
        "last",
        &[
            "-x",
            "-n",
            "16",
            "--time-format",
            "iso",
            "reboot",
            "shutdown",
        ],
        Duration::from_millis(1200),
    ) {
        let rows = recent_events(&output);
        if !rows.is_empty() {
            return Some(rows);
        }
    }
    // BusyBox last may lack system event support. Only report the current boot.
    let stat = read("/proc/stat")?;
    let boot = stat
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .parse::<i64>()
        .ok()?;
    Some(vec![s2_spec::PowerEvent::new(
        "boot",
        &crate::namespaces::format_unix_utc(boot),
        "current_boot_only",
        "proc/stat",
    )])
}

#[cfg(test)]
mod power_tests {
    use super::*;
    #[test]
    fn last_may_group_rows_by_session_instead_of_time() {
        let rows = recent_events(
            "reboot system boot linux 2026-01-01T11:00:00+0000\n\
             reboot system boot linux 2026-01-01T08:00:00+0000\n\
             shutdown system down linux 2026-01-01T10:00:00+0000",
        );
        assert_eq!(rows[1].event, "shutdown");
    }

    #[test]
    fn splits_actions_without_exporting_free_text() {
        let v = serde_json::json!({"type":"a(ssssuu)","data":[[["sleep:shutdown","private","secret","delay",0,42],["handle-lid-switch","other","","block",1,5]]]});
        let r = parse_inhibitors(&v).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].effect, "delay");
        assert_eq!(r[1].scope, "shutdown");
        assert_eq!(r[2].scope, "handle-lid-switch");
        assert!(!serde_json::to_string(&r).unwrap().contains("private"));
        assert!(parse_inhibitors(&Value::Null).is_none());
        assert!(
            parse_inhibitors(&serde_json::json!({"type":"a(ssssuu)","data":[[]]}))
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn history_distinguishes_boot_and_end_of_session() {
        let r = history_row("reboot system boot kernel 2026-01-01T08:15:12+0000 - crash").unwrap();
        assert_eq!(r.at_utc, "2026-01-01T08:15:12Z");
        assert_eq!(r.evidence, "session_ended_uncleanly");
        assert_eq!(
            history_row("shutdown system down linux 2026-01-01T00:00:05+00:00")
                .unwrap()
                .event,
            "shutdown"
        );
        assert!(history_row("reboot pts/0 terminal 2026-01-01T00:00:05+00:00").is_none());
    }
}
