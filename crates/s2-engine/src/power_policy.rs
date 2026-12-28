//! One host-local transaction per native power provider. No daemon, timer or
//! refresh loop. Keep the first checkpoint until a verified restore succeeds.
use crate::S2Error;
use s2_spec::context::power::{PowerPolicyReport, PowerSettingChange, ProviderEvidence};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::Path,
};
pub type Settings = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Inspect,
    Awake(bool),
    Restore(bool),
}
impl Request {
    pub fn parse(args: &[String], dry: bool) -> Result<Self, S2Error> {
        let name = match args {
            [s] if dry => Some(s),
            [s, flag] if !dry && flag == "--apply" => Some(s),
            [flag, s] if !dry && flag == "--apply" => Some(s),
            _ => None,
        };
        match name.map(String::as_str) {
            Some("awake") => Ok(Self::Awake(!dry)),
            Some("restore") => Ok(Self::Restore(!dry)),
            _ => Err(S2Error::Parse {
                message: "Expected awake or restore, with explicit --apply for changes".into(),
                hint: "s2 set power.policy awake".into(),
            }),
        }
    }
}

/// Scope binds the checkpoint to the plan / session that produced it.
/// Only fields in desired are writable. The other settings are observations.
#[derive(Default)]
pub struct Observation {
    pub evidence: Vec<ProviderEvidence>,
    pub provider: String,
    pub scope: String,
    pub settings: Settings,
    pub desired: Settings,
    pub warnings: Vec<String>,
    pub blockers: Vec<String>,
}
pub trait Provider {
    fn directory(&self) -> &'static Path;
    fn elevated(&self) -> bool;
    fn observe(&self) -> Result<Observation, String>;
    fn configure(&self, target: &Settings) -> Result<(), String>;
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    provider: String,
    scope: String,
    prior: Settings,
    goal: Settings,
}

fn check_path(path: &Path) -> Result<(), String> {
    for component in path.ancestors() {
        let meta = fs::symlink_metadata(component).map_err(|e| e.to_string())?;
        if meta.is_symlink() {
            return Err("Refusing a redirected policy checkpoint".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != 0 || meta.mode() & 0o022 != 0 {
                return Err("Power checkpoint needs a root-owned protected path".into());
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("Refusing a checkpoint reparse point".into());
            }
        }
    }
    Ok(())
}
fn lock(dir: &Path) -> Result<File, String> {
    let parent = dir.parent().ok_or("Missing checkpoint parent")?;
    check_path(parent)?;
    if !dir.try_exists().map_err(|e| e.to_string())? {
        fs::create_dir(dir).map_err(|e| e.to_string())?;
    }
    check_path(dir)?;
    let path = dir.join("policy.lock");
    if path.exists() {
        check_path(&path)?;
    }
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.try_lock()
        .map_err(|_| "Another power policy operation is running")?;
    Ok(f)
}
fn snapshot(o: &Observation) -> Result<Settings, String> {
    o.desired
        .keys()
        .map(|k| {
            Ok((
                k.clone(),
                o.settings
                    .get(k)
                    .ok_or_else(|| format!("Missing observation for {k}"))?
                    .clone(),
            ))
        })
        .collect()
}
fn verify(p: &dyn Provider, scope: &str, target: &Settings) -> Result<Observation, String> {
    let o = p.observe()?;
    verify_observation(&o, scope, target)?;
    Ok(o)
}
fn verify_observation(o: &Observation, scope: &str, target: &Settings) -> Result<(), String> {
    if o.scope != scope {
        return Err("Active plan or session changed".into());
    }
    let mismatches: Vec<_> = target
        .iter()
        .filter(|(k, v)| o.settings.get(*k) != Some(*v))
        .map(|(k, _)| k.as_str())
        .collect();
    if !mismatches.is_empty() {
        return Err(format!("Readback differs for {}", mismatches.join(", ")));
    }
    Ok(())
}
fn conflicts(saved: &Checkpoint, key: &str, value: &str) -> bool {
    saved.goal.get(key).map(String::as_str) != Some(value)
        && saved.prior.get(key).map(String::as_str) != Some(value)
}
pub fn execute(p: &dyn Provider, request: Request) -> Result<PowerPolicyReport, S2Error> {
    transaction(p, request).map_err(S2Error::Adapter)
}
fn transaction(p: &dyn Provider, request: Request) -> Result<PowerPolicyReport, String> {
    let live = matches!(request, Request::Awake(true) | Request::Restore(true));
    let dir = p.directory();
    if live && !p.elevated() {
        return Err(
            "Administrator privileges required on this machine. Preview without --apply.".into(),
        );
    }
    let _guard = if live { Some(lock(dir)?) } else { None };
    let mut o = p.observe()?;
    let path = dir.join("power-v1.json");
    let exists = path.try_exists().map_err(|e| e.to_string())?;
    let backup = if exists && request != Request::Inspect {
        check_path(&path)?;
        if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 65536 {
            return Err("Oversized power checkpoint".into());
        }
        let saved: Checkpoint =
            serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
                .map_err(|_| "Invalid power checkpoint")?;
        if saved.provider != o.provider
            || saved.scope != o.scope
            || saved.goal != o.desired
            || !saved.prior.keys().eq(saved.goal.keys())
        {
            return Err(
                "The original power plan or session must be active before restoring".into(),
            );
        }
        Some(saved)
    } else {
        None
    };
    let (operation, target) = match request {
        Request::Inspect => ("inspect", Settings::new()),
        Request::Awake(_) => ("awake", o.desired.clone()),
        Request::Restore(_) => (
            "restore",
            backup.as_ref().map(|b| b.prior.clone()).unwrap_or_default(),
        ),
    };
    if request != Request::Inspect {
        o.warnings.push("Keeping a machine awake on battery increases drain. Allow ventilation with the lid closed.".into());
        if !p.elevated() {
            o.blockers
                .push("Apply requires an administrator on the target".into())
        }
        if operation == "restore" && !exists {
            o.blockers.push("No saved power policy to restore".into())
        }
    }
    let prior = snapshot(&o)?;
    if let Some(saved) = &backup {
        for (k, value) in &prior {
            if conflicts(saved, k, value) {
                o.blockers.push(format!(
                    "{k} has changed outside S². Resolve the conflict before continuing."
                ));
            }
        }
    }
    let changes = target
        .iter()
        .filter(|(k, to)| prior.get(*k) != Some(*to))
        .map(|(k, to)| PowerSettingChange {
            setting: k.clone(),
            from: prior[k].clone(),
            to: to.clone(),
        })
        .collect::<Vec<_>>();
    let mut checkpoint = exists;
    if live {
        if !o.blockers.is_empty() {
            return Err(o.blockers.join(". "));
        }
        if target.is_empty() {
            return Err("No controllable native settings".into());
        }
        if !exists {
            let data = serde_json::to_vec(&Checkpoint {
                provider: o.provider.clone(),
                scope: o.scope.clone(),
                prior: prior.clone(),
                goal: target.clone(),
            })
            .map_err(|e| e.to_string())?;
            let mut file = File::create_new(&path).map_err(|e| e.to_string())?;
            if let Err(e) = file.write_all(&data).and_then(|_| file.sync_all()) {
                drop(file);
                fs::remove_file(&path).map_err(|e| e.to_string())?;
                return Err(e.to_string());
            }
            checkpoint = true;
        }
        let result = if changes.is_empty() {
            Ok(())
        } else {
            p.configure(&target)
        }
        .and_then(|_| verify(p, &o.scope, &target));
        match result {
            Ok(after) => {
                o.settings = after.settings;
                o.evidence = after.evidence;
            }
            Err(e) => {
                let rollback = p
                    .configure(&prior)
                    .and_then(|_| verify(p, &o.scope, &prior));
                if let Err(reason) = rollback {
                    return Err(format!(
                        "{e}. Rollback incomplete: {reason}. Saved checkpoint retained."
                    ));
                }
                if !exists {
                    fs::remove_file(&path).map_err(|e| e.to_string())?;
                }
                return Err(format!("{e}. Previous settings restored and verified."));
            }
        }
        if operation == "restore" {
            fs::remove_file(&path)
                .map_err(|e| format!("Native policy restored. Checkpoint cleanup failed: {e}"))?;
            checkpoint = false;
        }
    }
    if o.evidence.is_empty() {
        o.evidence.push(ProviderEvidence {
            provider: o.provider.clone(),
            scope: "machine".into(),
            observed: !o.settings.is_empty(),
            warnings: o.warnings.clone(),
            blockers: o.blockers.clone(),
        });
    }
    Ok(PowerPolicyReport {
        evidence: o.evidence,
        operation: operation.into(),
        provider: o.provider,
        settings: o.settings,
        changes,
        checkpoint,
        warnings: o.warnings,
        blockers: o.blockers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn external_changes_are_conflicts_but_recoverable_partial_writes_are_not() {
        let saved = Checkpoint {
            provider: "native".into(),
            scope: "machine".into(),
            prior: Settings::from([("idle".into(), "sleep".into())]),
            goal: Settings::from([("idle".into(), "ignore".into())]),
        };
        assert!(conflicts(&saved, "idle", "hibernate"));
        assert!(!conflicts(&saved, "idle", "ignore"));
        assert!(!conflicts(&saved, "idle", "sleep"));
    }
    #[test]
    fn rollback_verifies_source_even_when_effective_value_matches() {
        let mut o = Observation {
            scope: "active".into(),
            ..Default::default()
        };
        let prior = Settings::from([
            ("idle".into(), "sleep".into()),
            ("idle.source".into(), "inherited".into()),
        ]);
        o.settings = prior.clone();
        assert!(verify_observation(&o, "active", &prior).is_ok());
        assert!(verify_observation(&o, "other", &prior).is_err());
        o.settings.insert("idle.source".into(), "explicit".into());
        assert!(
            verify_observation(&o, "active", &prior)
                .unwrap_err()
                .contains("idle.source")
        );
    }
}
