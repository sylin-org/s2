//! Native login-manager policy. Never edit a distribution store or reload a
//! login session. The exact drop-in is the ownership marker.
use s2_engine::{
    S2Error,
    power_policy::{self, Observation, Provider, Request, Settings},
};
use s2_spec::context::power::PowerPolicyReport;
use std::{
    fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

mod gnome;
mod logind;
use s2_spec::context::power::ProviderEvidence;

/// Each driver owns its native context. The engine coordinates one checkpoint.
trait Flavor {
    fn name(&self) -> &str;
    fn scope(&self) -> &'static str;
    fn inspect(&self, o: &mut Observation) -> Result<(), String>;
    fn configure(&self, t: &Settings) -> Result<(), String>;
}
fn tool(name: &str) -> Option<PathBuf> {
    [
        "/usr/bin",
        "/usr/sbin",
        "/bin",
        "/run/current-system/sw/bin",
        "/run/current-system/profile/bin",
        "/run/privileged/bin",
    ]
    .iter()
    .map(|d| Path::new(d).join(name))
    .find(|p| p.is_file())
}
fn run(name: &str, args: &[&str]) -> Result<String, String> {
    let bin = tool(name).ok_or_else(|| format!("{name} unavailable"))?;
    let out = crate::command::run_cmd_capture_bounded_with_env(
        bin.to_str().unwrap(),
        args,
        &[("LC_ALL", "C")],
        Duration::from_secs(2),
        4096,
    )?;
    if !out.success {
        return Err(format!(
            "{name} could not access the selected power provider"
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
fn pid(name: &str) -> Vec<PathBuf> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|s| s.as_encoded_bytes().iter().all(u8::is_ascii_digit))
                && fs::read_to_string(p.join("comm")).is_ok_and(|v| v.trim() == name)
        })
        .collect()
}

struct Linux {
    login: logind::Logind,
    sessions: Vec<gnome::Session>,
}
impl Linux {
    fn drivers(&self) -> impl Iterator<Item = &dyn Flavor> {
        std::iter::once(&self.login as &dyn Flavor)
            .chain(self.sessions.iter().map(|s| s as &dyn Flavor))
    }
}
fn missing_sessions(o: &mut Observation) {
    for role in ["greeter", "desktop"] {
        if let std::collections::btree_map::Entry::Vacant(entry) =
            o.settings.entry(format!("{role}.gnome"))
        {
            entry.insert("not observed".into());
            o.evidence.push(ProviderEvidence {
                provider: "GNOME".into(),
                scope: role.into(),
                observed: false,
                warnings: vec![
                    "No active power manager observed. Inactive account settings are unknown."
                        .into(),
                ],
                blockers: Vec::new(),
            });
        }
    }
}
impl Provider for Linux {
    fn directory(&self) -> &'static Path {
        Path::new("/var/lib/s2-power")
    }
    fn elevated(&self) -> bool {
        run("id", &["-u"]).as_deref() == Ok("0")
    }
    fn observe(&self) -> Result<Observation, String> {
        let mut o = Observation {
            provider: format!("{} login manager", self.login.kind),
            scope: self.login.kind.into(),
            ..Default::default()
        };

        for driver in self.drivers() {
            let (w, b) = (o.warnings.len(), o.blockers.len());
            driver.inspect(&mut o)?;
            o.evidence.push(ProviderEvidence {
                provider: driver.name().into(),
                scope: driver.scope().into(),
                observed: if driver.scope() == "machine" {
                    o.settings.contains_key("machine.IdleAction")
                } else {
                    o.settings
                        .get(&format!("{}.gnome", driver.scope()))
                        .is_some_and(|v| v == "active")
                },
                warnings: o.warnings[w..].to_vec(),
                blockers: o.blockers[b..].to_vec(),
            });
        }
        missing_sessions(&mut o);
        if self.sessions.is_empty() && o.settings["machine.CanSuspend"] != "no" {
            o.warnings.push(
                "No active GNOME power manager observed. Inactive account policies are unknown."
                    .into(),
            );
        }
        Ok(o)
    }
    fn configure(&self, t: &Settings) -> Result<(), String> {
        for driver in self.drivers() {
            driver.configure(t)?;
        }
        Ok(())
    }
}

pub(super) fn execute(request: Request) -> Result<PowerPolicyReport, S2Error> {
    power_policy::execute(
        &Linux {
            login: logind::Logind::current(),
            sessions: gnome::discover(),
        },
        request,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inactive_sessions_have_no_claimed_settings_or_mutations() {
        let mut o = Observation::default();
        missing_sessions(&mut o);
        assert_eq!(o.evidence.len(), 2);
        assert!(o.evidence.iter().all(|p| !p.observed));
        assert!(o.desired.is_empty());
    }
}
