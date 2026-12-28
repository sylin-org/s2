//! Login-manager configuration and effective D-Bus readback.
use super::*;
const PROP: [&str; 4] = [
    "IdleAction",
    "HandleLidSwitch",
    "HandleLidSwitchExternalPower",
    "HandleLidSwitchDocked",
];
const KEY: &str = "machine.logind.drop_in";
const DROP: &str = "# Managed by S2 power.policy\n[Login]\nIdleAction=ignore\nHandleLidSwitch=ignore\nHandleLidSwitchExternalPower=ignore\nHandleLidSwitchDocked=ignore\n";
const DIR: &str = "99-s2-awake.conf";
fn login(args: &[&str], method: &str) -> Result<Vec<String>, String> {
    let mut cmd = vec![
        "--system",
        method,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    ];
    cmd.extend_from_slice(args);
    let raw = run("busctl", &cmd)?;
    let values = raw
        .lines()
        .filter_map(|v| {
            v.split_once(' ')
                .map(|(_, val)| val.trim_matches('"').to_string())
        })
        .collect::<Vec<_>>();
    if values.len() != args.len() {
        return Err("Missing login manager properties".into());
    }
    Ok(values)
}
fn state(path: &Path) -> Result<&'static str, String> {
    match fs::symlink_metadata(path) {
        Ok(m)
            if m.is_file()
                && m.uid() == 0
                && m.mode() & 0o022 == 0
                && m.len() == DROP.len() as u64
                && fs::read_to_string(path).is_ok_and(|t| t == DROP) =>
        {
            Ok("managed")
        }
        Ok(_) => Ok("external"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("absent"),
        Err(e) => Err(e.to_string()),
    }
}

pub(super) struct Logind {
    pub kind: &'static str,
    path: PathBuf,
}
impl Logind {
    pub(super) fn current() -> Self {
        let kind = if Path::new("/run/systemd/system").is_dir() {
            "systemd"
        } else {
            "elogind"
        };
        Self {
            kind,
            path: PathBuf::from(format!("/etc/{kind}/logind.conf.d/{DIR}")),
        }
    }
    fn reload(&self) -> Result<(), String> {
        if self.kind == "systemd" {
            run(
                "systemctl",
                &["kill", "--signal=HUP", "systemd-logind.service"],
            )?;
        } else {
            let processes = pid("elogind-daemon")
                .into_iter()
                .chain(pid("elogind"))
                .filter(|p| p.metadata().is_ok_and(|m| m.uid() == 0))
                .collect::<Vec<_>>();
            if processes.len() != 1 {
                return Err("Cannot identify an unambiguous root elogind process".into());
            }
            let leader = processes[0].file_name().unwrap().to_string_lossy();
            run("kill", &["-HUP", &leader])?;
        }
        Ok(())
    }
}
impl Flavor for Logind {
    fn scope(&self) -> &'static str {
        "machine"
    }
    fn name(&self) -> &str {
        self.kind
    }
    fn configure(&self, t: &Settings) -> Result<(), String> {
        let Some(mode) = t.get(KEY) else {
            return Ok(());
        };
        let dir = self.path.parent().unwrap();
        if !dir.exists() {
            fs::create_dir(dir).map_err(|e| e.to_string())?;
        }
        for d in dir.ancestors() {
            let meta = fs::symlink_metadata(d).map_err(|e| e.to_string())?;
            if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
                return Err("Refusing an unprotected or redirected login policy path".into());
            }
        }
        match (state(&self.path)?, mode.as_str()) {
            ("absent", "managed") => {
                let mut f = fs::File::create_new(&self.path).map_err(|e| e.to_string())?;
                if let Err(e) = f.write_all(DROP.as_bytes()).and_then(|_| f.sync_all()) {
                    fs::remove_file(&self.path).map_err(|e| e.to_string())?;
                    return Err(e.to_string());
                }
            }
            ("managed", "absent") => fs::remove_file(&self.path).map_err(|e| e.to_string())?,
            ("absent", "absent") | ("managed", "managed") => {}
            _ => return Err("Refusing to overwrite an external logind override".into()),
        }
        self.reload()?;
        // HUP delivery is asynchronous. Bound verification to this transaction.
        for _ in 0..10 {
            if let Ok(props) = login(&PROP, "get-property")
                && PROP
                    .iter()
                    .zip(props)
                    .all(|(k, v)| t.get(&format!("machine.{k}")) == Some(&v))
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err("Login manager readback differs. Check higher-priority drop-ins".into())
    }

    fn inspect(&self, o: &mut Observation) -> Result<(), String> {
        let config = self.path.parent().unwrap().parent().unwrap();
        let immutable = fs::canonicalize(config)
            .is_ok_and(|p| p.starts_with("/gnu/store") || p.starts_with("/nix/store"));
        if immutable {
            o.settings.insert(KEY.into(), "declarative".into());
            o.warnings.push("Machine policy is owned by the system generation. Only matching login settings and controllable session timers can be used.".into());
        } else {
            let status = state(&self.path)?;
            if status == "external" {
                o.blockers.push(format!("An administrator owns {DIR}"))
            }
            o.settings.insert(KEY.into(), status.into());
            o.desired.insert(KEY.into(), "managed".into());
        }
        match login(&PROP, "get-property") {
            Ok(props) => {
                for (k, v) in PROP.iter().zip(props) {
                    if immutable && v != "ignore" {
                        o.blockers.push(format!(
                            "Set {k}=ignore in the declarative login manager configuration"
                        ))
                    }
                    o.settings.insert(format!("machine.{k}"), v);
                    o.desired.insert(format!("machine.{k}"), "ignore".into());
                }
            }
            Err(e) => o
                .blockers
                .push(format!("Cannot read effective login policy. {e}")),
        }
        for name in ["CanSuspend", "CanHibernate"] {
            o.settings.insert(
                format!("machine.{name}"),
                login(&[name], "call")
                    .ok()
                    .and_then(|v| v.into_iter().next())
                    .unwrap_or_else(|| "unknown".into()),
            );
        }
        o.settings.insert(
            "machine.idle_seconds".into(),
            login(&["IdleActionUSec"], "get-property")
                .ok()
                .and_then(|v| v[0].parse::<u64>().ok())
                .map(|v| (v / 1_000_000).to_string())
                .unwrap_or_else(|| "unknown".into()),
        );
        o.settings.insert(
            "active_plan".into(),
            run("powerprofilesctl", &["get"]).unwrap_or_else(|_| "unknown".into()),
        );
        o.settings
            .insert("machine.scope".into(), "AC and battery".into());
        o.warnings.push("Manual sleep, lock, blanking and critical battery actions are unchanged. Independent desktop agents can still request sleep.".into());
        Ok(())
    }
}
