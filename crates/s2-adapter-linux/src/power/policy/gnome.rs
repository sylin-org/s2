//! Use the session owner's settings bus. Never import desktop environment
//! variables into a privileged process or expose them in a report.
use super::*;
const SCHEMA: &str = "org.gnome.settings-daemon.plugins.power";
pub(super) struct Session {
    proc: PathBuf,
    uid: u32,
    role: &'static str,
    env: Vec<String>,
    schema: Option<PathBuf>,
}
fn guix_path(package: &str, suffix: &str) -> Option<PathBuf> {
    fs::read_dir("/gnu/store")
        .ok()?
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .get(32..)
                .is_some_and(|s| s.starts_with(package))
        })
        .map(|e| e.path().join(suffix))
        .find(|p| p.exists())
}
pub(super) fn discover() -> Vec<Session> {
    let mut sessions = Vec::new();
    for proc in pid("gsd-power").into_iter().chain(pid(".gsd-power-real")) {
        let Ok(meta) = proc.metadata() else { continue };
        let uid = meta.uid();
        if uid == 0 {
            continue;
        }
        let Ok(exe) = fs::read_link(proc.join("exe")) else {
            continue;
        };
        if !["/usr/libexec", "/usr/lib", "/gnu/store", "/nix/store"]
            .iter()
            .any(|p| exe.starts_with(p))
            || !exe
                .metadata()
                .is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
        {
            continue;
        }
        let Ok(bytes) = fs::read(proc.join("environ")) else {
            continue;
        };
        let mut env = String::from_utf8_lossy(&bytes)
            .split('\0')
            .filter(|v| {
                v.starts_with("DBUS_SESSION_BUS_ADDRESS=")
                    || v.starts_with("XDG_RUNTIME_DIR=")
                    || v.starts_with("XDG_DATA_DIRS=")
                    || v.starts_with("XDG_CONFIG_HOME=")
                    || *v == "DCONF_PROFILE=gdm"
            })
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let role = if env.iter().any(|s| s == "DCONF_PROFILE=gdm") {
            "greeter"
        } else {
            "desktop"
        };
        let schema = if exe.starts_with("/gnu/store") {
            if let Some(module) = guix_path("-dconf-", "lib/gio/modules") {
                env.push(format!("GIO_EXTRA_MODULES={}", module.display()))
            }
            exe.parent()
                .and_then(Path::parent)
                .map(|d| d.join("share/glib-2.0/schemas"))
        } else {
            None
        };
        sessions.push(Session {
            proc,
            uid,
            role,
            env,
            schema,
        });
        if sessions.len() >= 3 {
            break;
        }
    }
    sessions.sort_by_key(|s| (s.role, s.uid));
    sessions
}
impl Session {
    fn settings(&self, action: &str, args: &[&str]) -> Result<String, String> {
        if !self.proc.metadata().is_ok_and(|m| m.uid() == self.uid)
            || !self
                .env
                .iter()
                .any(|s| s.starts_with("DBUS_SESSION_BUS_ADDRESS="))
        {
            return Err("Session changed or has no settings bus".into());
        }
        let raw = action == "read";
        let bin = if raw {
            tool("dconf").or_else(|| guix_path("-dconf-", "bin/dconf"))
        } else {
            tool("gsettings").or_else(|| guix_path("-glib-", "bin/gsettings"))
        }
        .ok_or("Missing GNOME power tools")?;
        let mut argv = vec![
            "-n".into(),
            "-H".into(),
            "-u".into(),
            format!("#{}", self.uid),
            "--".into(),
            "/usr/bin/env".into(),
        ];
        argv.extend(self.env.clone());
        if raw {
            // Open only the user's database. A normal dconf read also returns
            // system defaults. Supply the profile on a pipe as the session user.
            argv.extend([
                "/bin/sh".into(),
                "-c".into(),
                r#"printf 'user-db:user\n' | DCONF_PROFILE=/dev/stdin "$@""#.into(),
                "dconf-user".into(),
            ]);
        }
        argv.push(bin.to_string_lossy().into());
        if !raw && let Some(dir) = &self.schema {
            argv.push("--schemadir".into());
            argv.push(dir.to_string_lossy().into());
        }
        argv.push(action.to_string());
        if !raw {
            argv.push(SCHEMA.into());
        }
        argv.extend(args.iter().map(|s| s.to_string()));
        run("sudo", &argv.iter().map(String::as_str).collect::<Vec<_>>())
    }
    fn source(&self, k: &str) -> Result<String, String> {
        let raw = self.settings(
            "read",
            &[&format!("/org/gnome/settings-daemon/plugins/power/{k}")],
        )?;
        Ok(if raw.is_empty() {
            "inherited"
        } else {
            "explicit"
        }
        .into())
    }
    fn read(&self) -> Result<Settings, String> {
        let raw = self.settings("list-recursively", &[])?;
        let mut values = Settings::new();
        for line in raw.lines() {
            let mut cols = line.split_whitespace();
            if cols.next() != Some(SCHEMA) {
                continue;
            }
            let (Some(key), Some(val)) = (cols.next(), cols.next()) else {
                continue;
            };
            if matches!(
                key,
                "sleep-inactive-ac-type"
                    | "sleep-inactive-battery-type"
                    | "sleep-inactive-ac-timeout"
                    | "sleep-inactive-battery-timeout"
            ) {
                values.insert(key.into(), val.trim_matches('\'').into());
            }
        }
        if values.len() != 4 {
            return Err("Incomplete GNOME policy".into());
        }
        Ok(values)
    }
}
impl Flavor for Session {
    fn name(&self) -> &str {
        "GNOME"
    }
    fn scope(&self) -> &'static str {
        self.role
    }
    fn inspect(&self, o: &mut Observation) -> Result<(), String> {
        let role = self.role;
        let key = format!("{role}.gnome");
        if o.settings.contains_key(&key) {
            o.blockers.push(format!(
                "Multiple {role} sessions. Select a single active session."
            ));
            return Ok(());
        }
        let Ok(values) = self.read() else {
            o.settings.insert(key, "unknown".into());
            o.blockers
                .push(format!("Cannot verify the {role} GNOME power provider"));
            return Ok(());
        };
        o.scope.push_str(&format!("/{role}/{}", self.uid));
        // Bind to the selected database without publishing the user's paths.
        if let Some(config) = self.env.iter().find(|v| v.starts_with("XDG_CONFIG_HOME=")) {
            o.scope.push_str(&format!("/{}:{config}", config.len()));
        }
        o.settings.insert(key, "active".into());
        for (k, v) in values {
            let id = format!("{role}.{k}");
            if k.ends_with("-type") {
                match self.source(&k) {
                    Ok(source) => {
                        let target = if v == "nothing" {
                            source.clone()
                        } else {
                            "explicit".into()
                        };
                        o.settings.insert(format!("{id}.source"), source);
                        o.desired.insert(format!("{id}.source"), target);
                    }
                    Err(_) => o
                        .blockers
                        .push(format!("Cannot determine inherited settings for {role}")),
                }
                o.desired.insert(id.clone(), "nothing".into());
            }
            o.settings.insert(id, v);
        }
        Ok(())
    }
    fn configure(&self, t: &Settings) -> Result<(), String> {
        let current = self.read()?;
        for k in ["sleep-inactive-ac-type", "sleep-inactive-battery-type"] {
            let id = format!("{}.{k}", self.role);

            let Some(v) = t.get(&id) else { continue };
            let origin = t
                .get(&format!("{id}.source"))
                .ok_or("Unknown setting origin")?;
            match change(&current[k], &self.source(k)?, v, origin)? {
                Some("reset") => {
                    self.settings("reset", &[k])?;
                }
                Some(_) => {
                    self.settings("set", &[k, v])?;
                }
                None => {}
            }
        }
        Ok(())
    }
}

fn change(
    current: &str,
    source: &str,
    target: &str,
    origin: &str,
) -> Result<Option<&'static str>, String> {
    if !matches!(origin, "inherited" | "explicit")
        || target.is_empty()
        || !target.bytes().all(|c| c.is_ascii_lowercase() || c == b'-')
    {
        return Err("Invalid GNOME setting or origin".into());
    }
    Ok(if source == origin && current == target {
        None
    } else if origin == "inherited" {
        Some("reset")
    } else {
        Some("set")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restore_inheritance_even_if_system_default_equals_override() {
        assert_eq!(
            change("suspend", "explicit", "suspend", "inherited"),
            Ok(Some("reset"))
        );
        assert_eq!(
            change("nothing", "explicit", "suspend", "inherited"),
            Ok(Some("reset"))
        );
        assert_eq!(
            change("nothing", "inherited", "nothing", "explicit"),
            Ok(Some("set"))
        );
        assert_eq!(
            change("nothing", "inherited", "nothing", "inherited"),
            Ok(None)
        );
        assert!(change("nothing", "explicit", "suspend", "unknown").is_err());
    }
}
