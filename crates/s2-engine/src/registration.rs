//! Stable registration names and ownership checks used by startup and runtime.
use std::{io, path::Path};

pub const MARKER: &str = "# Managed by s2 install";
pub const TASK_DESCRIPTION: &str = "Managed by s2 install";
pub const SYSTEM_UNIT: &str = "/etc/systemd/system/s2.service";
pub const USER_UNIT: &str = ".config/systemd/user/s2.service";
pub const RC_SYSTEM: &str = "/usr/local/etc/rc.d/s2";
pub const RC_USER: &str = ".local/etc/rc.d/s2";
pub const OPENRC: &str = "/etc/init.d/s2";
pub const NIXOS: &str = "/etc/nixos/s2.nix";
pub const RUNIT_LINK: &str = "/var/service/s2";
pub const RUNIT: &str = "/etc/sv/s2/run";
pub const MACHINE_TASK: &str = "S2-Machine";
pub const USER_TASK_PREFIX: &str = "S2-";
pub const SCOPE: &str = "S2_STARTUP_SCOPE";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    Machine,
}

impl Scope {
    pub fn active() -> Option<Self> {
        match std::env::var(SCOPE).as_deref() {
            Ok("machine") => Some(Self::Machine),
            Ok("user") => Some(Self::User),
            _ => None,
        }
    }
}

pub fn managed(path: &Path) -> io::Result<bool> {
    use std::io::Read;
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
        Ok(meta) if meta.is_file() => {
            let mut prefix = Vec::new();
            std::fs::File::open(path)?
                .take(512)
                .read_to_end(&mut prefix)?;
            if String::from_utf8_lossy(&prefix)
                .lines()
                .take(2)
                .any(|l| l == MARKER)
            {
                return Ok(true);
            }
        }
        _ => {}
    }
    Err(io::Error::other("Refusing to change an unmanaged file"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ownership_is_required_before_replacement_or_removal() {
        let path = crate::test_support::unique_path("registration");
        assert!(!managed(&path).unwrap());
        std::fs::write(&path, "unmanaged").unwrap();
        assert!(managed(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "unmanaged");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh
{MARKER}
"
            ),
        )
        .unwrap();
        assert!(managed(&path).unwrap());
        std::fs::remove_file(path).unwrap();
    }
}
