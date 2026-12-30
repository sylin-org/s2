//! Read output metadata only. Never pass these endpoints to capture or clipboard.
//! Native seat discovery belongs here. Row queries stay in the engine.

use crate::seat::field;

#[derive(Debug, PartialEq, Eq)]
enum Source<'a> {
    X11(&'a str),
    Gamescope,
    Wayland,
}

fn source<'a>(kind: &str, desktop: Option<&str>, display: Option<&'a str>) -> Option<Source<'a>> {
    match kind {
        "x11" => Some(Source::X11(display?)),
        "wayland" if desktop == Some("gamescope") => Some(Source::Gamescope),
        "wayland" => Some(Source::Wayland),
        _ => None,
    }
}

fn local_display(value: &str) -> Option<&str> {
    let index = value.strip_prefix(':')?;
    let (_, canonical) = super::parse_x11_socket_name(&format!("X{index}"))?;
    (canonical == value).then_some(value)
}

fn gamescope_display(environment: &str) -> Option<&str> {
    local_display(field(environment, "DISPLAY")?)
}

#[cfg(target_os = "linux")]
pub(super) fn machine() -> bool {
    use s2_engine::registration::Scope;
    Scope::active() == Some(Scope::Machine)
        && super::current_effective_uid() == Some(0)
        && std::env::var_os("S2_WLROOTS_USER").is_none()
        && super::non_empty_env("DISPLAY").is_none()
        && super::non_empty_env("WAYLAND_DISPLAY").is_none()
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::command::run_prepared_capture_bounded;
    use crate::desktop::{
        MAX_MONITOR_TEXT_BYTES, MONITOR_QUERY_TIMEOUT, wlroots, wlroots_seat, x11,
    };
    use crate::seat::{LocalSeat, active};
    use s2_spec::DisplayMonitorRecord;
    use std::os::unix::{
        fs::{FileTypeExt, MetadataExt},
        process::CommandExt,
    };
    use std::process::Command;

    fn command(seat: &LocalSeat, path: &'static str) -> Command {
        let mut cmd = Command::new(path);
        cmd.current_dir("/")
            .env_clear()
            .uid(seat.uid)
            .gid(seat.gid)
            .env("LC_ALL", "C")
            .env("XDG_RUNTIME_DIR", format!("/run/user/{}", seat.uid));
        cmd
    }

    fn read(cmd: Command, limit: usize) -> Result<String, &'static str> {
        let out =
            run_prepared_capture_bounded(cmd, "display inventory", MONITOR_QUERY_TIMEOUT, limit)
                .map_err(|_| "Display metadata helper unavailable or timed out")?;
        if !out.success {
            return Err("Display metadata helper could not query the active desktop");
        }
        String::from_utf8(out.stdout).map_err(|_| "Invalid display metadata")
    }

    fn unlocked(seat: &LocalSeat) -> Result<(), &'static str> {
        let mut cmd = command(seat, "/usr/bin/loginctl");
        cmd.args(["show-session", &seat.session, "-p", "LockedHint", "--value"]);
        if read(cmd, 64)?.trim() != "no" || active().as_ref() != Some(seat) {
            return Err("The local desktop is locked or changed during enumeration");
        }
        Ok(())
    }

    fn xrandr(
        seat: &LocalSeat,
        display: &str,
        gamescope: bool,
    ) -> Result<Vec<DisplayMonitorRecord>, &'static str> {
        let display = local_display(display).ok_or("No local X display selected")?;
        let socket = format!("/tmp/.X11-unix/X{}", &display[1..]);
        let identity = || {
            std::fs::symlink_metadata(&socket)
                .ok()
                .filter(|m| {
                    m.file_type().is_socket()
                        && (m.uid() == seat.uid || (!gamescope && m.uid() == 0))
                })
                .map(|m| (m.dev(), m.ino()))
        };
        let before = identity().ok_or("Missing or untrusted X display socket")?;
        let mut cmd = command(seat, "/usr/bin/xrandr");
        cmd.env("DISPLAY", display).arg("--current");
        let text = read(cmd, MAX_MONITOR_TEXT_BYTES)?;
        if identity() != Some(before) {
            return Err("X display changed during enumeration");
        }
        Ok(x11::parse_xrandr_output(&text))
    }

    pub(in crate::desktop) fn monitors() -> Result<Vec<DisplayMonitorRecord>, &'static str> {
        let Some(seat) = active() else {
            return Ok(Vec::new());
        };
        unlocked(&seat)?;
        let runtime = format!("/run/user/{}", seat.uid);
        let rows = match source(&seat.kind, seat.desktop.as_deref(), seat.display.as_deref()) {
            Some(Source::X11(display)) => xrandr(&seat, display, false)?,
            Some(Source::Gamescope) => {
                // Gamescope has multiple X servers. Read its selection as the user,
                // never source the file or inherit any other session variables.
                let file = format!("{runtime}/gamescope-environment");
                if !std::fs::symlink_metadata(&file)
                    .is_ok_and(|m| m.is_file() && m.uid() == seat.uid && m.len() <= 65536)
                {
                    return Err("Gamescope display selection unavailable");
                }
                let mut cmd = command(&seat, "/usr/bin/head");
                cmd.args(["-c", "65537", &file]);
                let env = read(cmd, 65536)?;
                let display = gamescope_display(&env).ok_or("Ambiguous Gamescope display")?;
                xrandr(&seat, display, true)?
            }
            Some(Source::Wayland) => {
                let endpoint = || {
                    wlroots_seat::Seat::endpoint(&runtime, seat.uid)
                        .map_err(|_| "Expected one local Wayland socket")
                };
                let before = endpoint()?;
                let mut cmd = command(&seat, "/usr/bin/wlr-randr");
                cmd.env("WAYLAND_DISPLAY", &before.0);
                let text = read(cmd, MAX_MONITOR_TEXT_BYTES)?;
                if endpoint()? != before {
                    return Err("Wayland display changed during enumeration");
                }
                wlroots::parse_wlr_randr_output(&text)
            }
            None => return Err("No unambiguous display for the active session"),
        };
        unlocked(&seat)?;
        Ok(rows)
    }
}

#[cfg(target_os = "linux")]
pub(super) use linux::monitors;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_seat_protocol_and_only_its_selected_display() {
        assert_eq!(source("x11", None, Some(":7")), Some(Source::X11(":7")));
        assert_eq!(source("x11", None, None), None);
        assert_eq!(source("tty", None, Some(":0")), None);
        assert_eq!(source("wayland", None, Some(":0")), Some(Source::Wayland));
        assert_eq!(
            source("wayland", Some("gamescope"), None),
            Some(Source::Gamescope)
        );
        assert_eq!(
            gamescope_display("OTHER_DISPLAY=:0\nDISPLAY=:1\n"),
            Some(":1")
        );
    }

    #[test]
    fn rejects_ambiguous_remote_and_noncanonical_displays() {
        for bad in [
            "DISPLAY=:1\nDISPLAY=:0",
            "OTHER=:0",
            "DISPLAY=example.invalid:0",
            "DISPLAY=:0.0",
            "DISPLAY=:00",
            "DISPLAY=:",
            "DISPLAY=:3/../1",
            "DISPLAY=:1;id",
        ] {
            assert_eq!(gamescope_display(bad), None);
        }
    }
}
