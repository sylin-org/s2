//! Bind machine audio helpers to one active, local desktop user.
//! Never pass a desktop socket or its configuration to a root audio client.
use crate::command::{CmdOutput, run_prepared_capture_bounded};
use std::{process::Command, time::Duration};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Session {
    Caller,
    #[cfg(target_os = "linux")]
    Desktop {
        uid: u32,
        gid: u32,
        session: String,
    },
    #[cfg(target_os = "linux")]
    Unavailable,
}

#[cfg(any(target_os = "linux", test))]
fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut values = text
        .lines()
        .filter_map(|s| s.split_once('='))
        .filter(|(k, _)| *k == key);
    let value = values.next()?.1;
    values.next().is_none().then_some(value)
}

#[cfg(any(target_os = "linux", test))]
fn local_uid(seat: &str, session: &str) -> Option<u32> {
    let uid = field(seat, "ACTIVE_UID")?.parse::<u32>().ok()?;
    (uid > 0
        && uid < u32::MAX
        && field(session, "UID")? == uid.to_string()
        && field(session, "SEAT")? == "seat0"
        && field(session, "REMOTE")? == "0"
        && field(session, "CLASS")? == "user"
        && field(session, "ACTIVE")? == "1"
        && field(session, "STATE")? == "active"
        && matches!(field(session, "TYPE")?, "wayland" | "x11"))
    .then_some(uid)
}

#[cfg(target_os = "linux")]
fn desktop() -> Option<Session> {
    use std::{fs, os::unix::fs::MetadataExt, path::Path};
    fn record(path: &Path) -> Option<String> {
        let m = path.symlink_metadata().ok()?;
        if !m.is_file() || m.uid() != 0 || m.mode() & 0o022 != 0 || m.len() > 65536 {
            return None;
        }
        fs::read_to_string(path).ok()
    }
    let seats = Path::new("/run/systemd/seats");
    if fs::read_dir(seats).ok()?.take(2).count() != 1 {
        return None;
    }
    let seat = record(&seats.join("seat0"))?;
    let name = field(&seat, "ACTIVE")?;
    if name.is_empty() || !name.bytes().all(|v| v.is_ascii_alphanumeric()) {
        return None;
    }
    let session = record(&Path::new("/run/systemd/sessions").join(name))?;
    let uid = local_uid(&seat, &session)?;
    let m = fs::symlink_metadata(format!("/run/user/{uid}")).ok()?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 || m.gid() == 0 {
        return None;
    }
    Some(Session::Desktop {
        uid,
        gid: m.gid(),
        session: name.into(),
    })
}

impl Session {
    pub(crate) fn current() -> Self {
        #[cfg(target_os = "linux")]
        if s2_engine::registration::Scope::active() == Some(s2_engine::registration::Scope::Machine)
        {
            return desktop().unwrap_or(Self::Unavailable);
        }
        Self::Caller
    }

    pub(crate) fn unavailable_reason(&self) -> &'static str {
        #[cfg(target_os = "linux")]
        match self {
            Self::Unavailable => {
                return "PipeWire or PulseAudio requires one active local desktop user with a private runtime directory";
            }
            Self::Desktop { uid, .. } => {
                use std::os::unix::fs::{FileTypeExt, MetadataExt};
                let owned = |name: &str| {
                    std::fs::symlink_metadata(format!("/run/user/{uid}/{name}"))
                        .is_ok_and(|m| m.file_type().is_socket() && m.uid() == *uid)
                };
                let pulse = owned("pulse/native");
                let pipe = owned("pipewire-0");
                if !pulse && !pipe {
                    return "No PipeWire or PulseAudio socket owned by the active desktop user";
                }
                if !(pulse && crate::sysfs::tool("pactl").is_some()
                    || pipe && crate::sysfs::tool("wpctl").is_some())
                {
                    return "The service needs wpctl for PipeWire or pactl for PulseAudio on its PATH";
                }
            }
            Self::Caller => {}
        }
        "No reachable PipeWire or PulseAudio server with active endpoints on this host"
    }

    pub(crate) fn valid(&self) -> bool {
        *self == Self::current()
    }

    pub(crate) fn command(&self, program: &str) -> Result<Command, String> {
        if !self.valid() {
            return Err("Audio session changed".into());
        }
        let path = crate::sysfs::tool(program).ok_or_else(|| format!("{program} unavailable"))?;
        let mut cmd = Command::new(path);
        cmd.env("LC_ALL", "C");
        #[cfg(target_os = "linux")]
        match self {
            Self::Caller => {}
            Self::Unavailable => return Err("No unambiguous active desktop session".into()),
            Self::Desktop { uid, gid, .. } => {
                use std::os::unix::{
                    fs::{FileTypeExt, MetadataExt},
                    process::CommandExt,
                };
                let dir = format!("/run/user/{uid}");
                let pulse = matches!(program, "pactl" | "parec");
                let socket = if pulse {
                    format!("{dir}/pulse/native")
                } else {
                    format!("{dir}/pipewire-0")
                };
                if !std::fs::symlink_metadata(&socket)
                    .is_ok_and(|m| m.file_type().is_socket() && m.uid() == *uid)
                {
                    return Err("Active audio socket unavailable".into());
                }
                cmd.env_clear()
                    .current_dir("/")
                    .uid(*uid)
                    .gid(*gid)
                    .env("PATH", "/usr/bin:/bin:/run/current-system/sw/bin")
                    .env("LC_ALL", "C")
                    .env("XDG_RUNTIME_DIR", &dir);
                if pulse {
                    cmd.env("PULSE_SERVER", format!("unix:{socket}"));
                } else {
                    cmd.env("PIPEWIRE_RUNTIME_DIR", &dir);
                }
            }
        }
        Ok(cmd)
    }

    pub(crate) fn run(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
    ) -> Result<CmdOutput, String> {
        let mut cmd = self.command(program)?;
        cmd.args(args);
        let out = run_prepared_capture_bounded(cmd, program, timeout, 4 * 1024 * 1024)?;
        if !self.valid() {
            return Err("Audio session changed during request".into());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_active_local_graphical_users_match_the_seat() {
        let seat = "ACTIVE_UID=1001\n";
        let s =
            "UID=1001\nACTIVE=1\nSTATE=active\nCLASS=user\nREMOTE=0\nSEAT=seat0\nTYPE=wayland\n";
        assert_eq!(local_uid(seat, s), Some(1001));
        assert_eq!(local_uid(seat, &s.replace("wayland", "x11")), Some(1001));
        for (a, b) in [
            ("1001", "1002"),
            ("user", "greeter"),
            ("REMOTE=0", "REMOTE=1"),
            ("wayland", "tty"),
            ("seat0", "seat1"),
            ("active", "closing"),
            ("ACTIVE=1", "ACTIVE=0"),
        ] {
            assert_eq!(local_uid(seat, &s.replace(a, b)), None);
        }
        assert_eq!(local_uid(seat, &format!("{s}UID=1001\n")), None);
        assert_eq!(local_uid("ACTIVE_UID=0", &s.replace("1001", "0")), None);
    }
}
