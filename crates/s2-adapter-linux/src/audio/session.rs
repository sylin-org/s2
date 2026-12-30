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

impl Session {
    pub(crate) fn current() -> Self {
        #[cfg(target_os = "linux")]
        if s2_engine::registration::Scope::active() == Some(s2_engine::registration::Scope::Machine)
        {
            return match crate::seat::active() {
                Some(seat) => Self::Desktop {
                    uid: seat.uid,
                    gid: seat.gid,
                    session: seat.session,
                },
                None => Self::Unavailable,
            };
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
