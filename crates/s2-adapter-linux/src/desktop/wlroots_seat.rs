//! Opt-in display access for a system service on a single-seat wlroots host.
//! Never export the user's runtime directory or session bus to the daemon.

#[cfg(target_os = "linux")]
use super::{CAPTURE_TIMEOUT, MAX_CAPTURE_BYTES, MAX_MONITOR_TEXT_BYTES, MONITOR_QUERY_TIMEOUT};
#[cfg(target_os = "linux")]
use s2_spec::DisplayMonitorRecord;

fn account(raw: &str) -> Option<(u32, u32)> {
    let (user, group) = raw.split_once(':')?;
    let valid_id = |s: &str| {
        s.parse::<u32>()
            .ok()
            .filter(|id| (1..u32::MAX).contains(id))
    };
    Some((valid_id(user)?, valid_id(group)?))
}

fn active_local_wayland(properties: &str, uid: u32) -> bool {
    let owner = format!("User={uid}");
    [
        owner.as_str(),
        "Seat=seat0",
        "Class=user",
        "Type=wayland",
        "Remote=no",
        "Active=yes",
        "LockedHint=no",
    ]
    .iter()
    .all(|expected| properties.lines().any(|line| line == *expected))
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct Seat {
    uid: u32,
    gid: u32,
    runtime: String,
    socket: String,
    session: String,
    identity: (u64, u64),
}

/// Absence of the setting preserves normal same-UID discovery. An explicit
/// setting never falls back to another user, Xwayland or a desktop portal.
#[cfg(target_os = "linux")]
pub(crate) fn configured() -> Option<Result<Seat, String>> {
    let raw = std::env::var_os("S2_WLROOTS_USER")?;
    Some(Seat::resolve(&raw.to_string_lossy()))
}

#[cfg(target_os = "linux")]
impl Seat {
    fn resolve(raw: &str) -> Result<Self, String> {
        let (uid, gid) = account(raw).ok_or("S2_WLROOTS_USER requires a non-root UID:GID")?;
        if super::current_effective_uid() != Some(0) {
            return Err("S2_WLROOTS_USER is for a system service only".into());
        }
        let runtime = format!("/run/user/{uid}");
        let (socket, identity) = Self::endpoint(&runtime, uid)?;
        let mut seat = Self {
            uid,
            gid,
            runtime,
            socket,
            identity,
            session: String::new(),
        };
        seat.session = seat.active_session()?;
        Ok(seat)
    }

    pub(super) fn endpoint(runtime: &str, uid: u32) -> Result<(String, (u64, u64)), String> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let meta = std::fs::symlink_metadata(runtime).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err("Expected a private runtime directory owned by the desktop user".into());
        }
        let mut sockets = std::fs::read_dir(runtime)
            .map_err(|e| e.to_string())?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                if !super::is_wayland_socket_name(&name) {
                    return None;
                }
                let meta = entry.metadata().ok()?;
                (meta.file_type().is_socket() && meta.uid() == uid)
                    .then_some((name, (meta.dev(), meta.ino())))
            });
        let socket = sockets
            .next()
            .ok_or("No Wayland socket for configured user")?;
        if sockets.next().is_some() {
            return Err(
                "Multiple Wayland sockets for configured user, refusing ambiguous display".into(),
            );
        }
        Ok(socket)
    }

    fn active_session(&self) -> Result<String, String> {
        let session = self.loginctl(&["show-seat", "seat0", "-p", "ActiveSession", "--value"])?;
        let id = session.trim();
        if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err("No active session on seat0".into());
        }
        let properties = self.loginctl(&[
            "show-session",
            id,
            "-p",
            "User",
            "-p",
            "Seat",
            "-p",
            "Class",
            "-p",
            "Type",
            "-p",
            "Remote",
            "-p",
            "Active",
            "-p",
            "LockedHint",
        ])?;
        if !active_local_wayland(&properties, self.uid) {
            return Err(
                "Configured user needs an active, unlocked local Wayland session on seat0".into(),
            );
        }
        Ok(id.to_owned())
    }

    fn run(
        &self,
        path: &'static str,
        args: &[&str],
        timeout: std::time::Duration,
        limit: usize,
    ) -> Result<Vec<u8>, String> {
        use std::os::unix::process::CommandExt;

        let mut cmd = std::process::Command::new(path);
        cmd.gid(self.gid)
            .uid(self.uid)
            .current_dir("/")
            .env_clear()
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("WAYLAND_DISPLAY", &self.socket)
            .args(args);
        let out = crate::command::run_prepared_capture_bounded(cmd, path, timeout, limit)?;
        if !out.success {
            return Err(format!("{path} failed in the configured desktop session"));
        }
        Ok(out.stdout)
    }

    fn loginctl(&self, args: &[&str]) -> Result<String, String> {
        let bytes = self.run("/usr/bin/loginctl", args, MONITOR_QUERY_TIMEOUT, 4096)?;
        String::from_utf8(bytes).map_err(|e| e.to_string())
    }

    pub(crate) fn monitors(&self) -> Result<Vec<DisplayMonitorRecord>, String> {
        let bytes = self.run(
            "/usr/bin/wlr-randr",
            &[],
            MONITOR_QUERY_TIMEOUT,
            MAX_MONITOR_TEXT_BYTES,
        )?;
        Ok(super::wlroots::parse_wlr_randr_output(
            &String::from_utf8_lossy(&bytes),
        ))
    }

    pub(super) fn capture(
        &self,
        output: &DisplayMonitorRecord,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let args = super::hyprland::build_grim_args(Some(output));
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let bytes = self.run("/usr/bin/grim", &args, CAPTURE_TIMEOUT, MAX_CAPTURE_BYTES)?;
        super::parse_ppm_p6(&bytes)
    }
}

#[cfg(target_os = "linux")]
struct Reader {
    seat: Seat,
    guard: super::dbus_portal::logind::Guard,
    output: DisplayMonitorRecord,
    opts: s2_spec::DisplayCaptureOptions,
}

#[cfg(target_os = "linux")]
pub(crate) fn open(
    key: Option<&str>,
    opts: s2_spec::DisplayCaptureOptions,
) -> Option<Result<Box<dyn s2_engine::display::DisplayCaptureSession>, s2_engine::S2Error>> {
    use s2_engine::S2Error::Adapter;
    let seat = configured()?;
    Some((|| {
        let seat = seat.map_err(Adapter)?;
        let monitors = seat.monitors().map_err(Adapter)?;
        let output = super::resolve_target_monitor(&monitors, key)?
            .ok_or_else(|| Adapter("No active wlroots output".into()))?
            .clone();
        let guard = super::dbus_portal::logind::Guard::connect(&seat.session).map_err(Adapter)?;
        Ok(Box::new(Stream {
            reader: Reader {
                seat,
                guard,
                output,
                opts,
            },
            previous: None,
            pipeline: None,
        })
            as Box<dyn s2_engine::display::DisplayCaptureSession>)
    })())
}

#[cfg(target_os = "linux")]
impl Reader {
    fn check(&mut self) -> Result<(), String> {
        let (socket, identity) = Seat::endpoint(&self.seat.runtime, self.seat.uid)?;
        if socket != self.seat.socket || identity != self.seat.identity {
            return Err("Wayland socket changed during capture".into());
        }
        self.guard.check(self.seat.uid)
    }

    fn read(&mut self) -> Frame {
        use s2_engine::S2Error::Adapter;
        let t = std::time::Instant::now();
        self.check().map_err(Adapter)?;
        let a = t.elapsed();
        let (w, h, rgb) = self.seat.capture(&self.output).map_err(Adapter)?;
        let b = t.elapsed();
        // Never publish a capture spanning a lock or seat withdrawal.
        self.check().map_err(Adapter)?;
        let c = t.elapsed();
        let image = super::finalize_captured_image(self.output.id.clone(), w, h, rgb, self.opts);
        if std::env::var_os("S2_DISPLAY_TIMING").is_some() {
            eprintln!(
                "seat us: pre={} read={} post={} resize={}",
                a.as_micros(),
                (b - a).as_micros(),
                (c - b).as_micros(),
                (t.elapsed() - c).as_micros()
            );
        }
        Ok(image)
    }
}

#[cfg(target_os = "linux")]
type Frame = Result<s2_engine::display::RawDisplayImage, s2_engine::S2Error>;

#[cfg(target_os = "linux")]
struct Stream {
    reader: Reader,
    previous: Option<s2_engine::display::RawDisplayImage>,
    pipeline: Option<Pipeline>,
}

#[cfg(target_os = "linux")]
struct Worker {
    request: std::sync::mpsc::SyncSender<std::time::Instant>,
    frame: std::sync::mpsc::Receiver<Frame>,
}

#[cfg(target_os = "linux")]
impl Worker {
    fn spawn(source: &Reader) -> Option<Self> {
        use std::sync::mpsc::{RecvTimeoutError, sync_channel};
        let mut reader = Reader {
            guard: super::dbus_portal::logind::Guard::connect(&source.seat.session).ok()?,
            seat: source.seat.clone(),
            output: source.output.clone(),
            opts: source.opts,
        };
        let (request, start) = sync_channel::<std::time::Instant>(1);
        let (send, frame) = sync_channel(0);
        std::thread::Builder::new()
            .name("s2-wlroots".into())
            .spawn(move || {
                while let Ok(when) = start.recv() {
                    // Only one request per worker can be outstanding. Dropping the
                    // sender cancels scheduled work even before its deadline.
                    let delay = when.saturating_duration_since(std::time::Instant::now());
                    if !matches!(start.recv_timeout(delay), Err(RecvTimeoutError::Timeout)) {
                        break;
                    }
                    if send.send(reader.read()).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { request, frame })
    }
}

#[cfg(target_os = "linux")]
struct Pipeline {
    workers: [Worker; 2],
    next: std::time::Instant,
    interval: std::time::Duration,
    oldest: usize,
}

#[cfg(target_os = "linux")]
impl Pipeline {
    fn new(source: &Reader, interval: std::time::Duration) -> Option<Self> {
        let workers = [Worker::spawn(source)?, Worker::spawn(source)?];
        let now = std::time::Instant::now();
        workers[0].request.send(now).ok()?;
        workers[1].request.send(now + interval).ok()?;
        Some(Self {
            workers,
            next: now + interval * 2,
            interval,
            oldest: 0,
        })
    }

    fn take(&mut self) -> Frame {
        let worker = &self.workers[self.oldest];
        let disconnected = || s2_engine::S2Error::Adapter("Wayland capture worker stopped".into());
        let frame = worker.frame.recv().map_err(|_| disconnected())??;
        let when = self.next.max(std::time::Instant::now());
        worker.request.send(when).map_err(|_| disconnected())?;
        self.next = when + self.interval;
        self.oldest ^= 1;
        Ok(frame)
    }
}

#[cfg(target_os = "linux")]
impl s2_engine::display::DisplayCaptureSession for Stream {
    fn start_paced(&mut self, interval: std::time::Duration) -> bool {
        // Restrict overlap to high-rate previews with a bounded memory footprint.
        if interval > std::time::Duration::from_millis(50)
            || u64::from(self.reader.output.width) * u64::from(self.reader.output.height)
                > 1920 * 1080
        {
            return false;
        }
        self.pipeline = Pipeline::new(&self.reader, interval);
        self.pipeline.is_some()
    }

    fn capture_next(
        &mut self,
    ) -> Result<Option<s2_engine::display::RawDisplayImage>, s2_engine::S2Error> {
        let image = if let Some(pipeline) = &mut self.pipeline {
            let frame = pipeline.take()?;
            // The consumer may have been blocked on encoding across a lock.
            self.reader.check().map_err(s2_engine::S2Error::Adapter)?;
            frame
        } else {
            self.reader.read()?
        };
        if self.previous.as_ref() == Some(&image) {
            return Ok(None);
        }
        self.previous = Some(image.clone());
        Ok(Some(image))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labwc_requires_explicit_non_root_account_and_active_local_seat() {
        assert_eq!(account("1200:1201"), Some((1200, 1201)));
        for invalid in ["", "root", "0:1201", "1200:0", "1200:-1", "4294967295:1201"] {
            assert_eq!(account(invalid), None);
        }
        let session = "User=1200\nSeat=seat0\nRemote=no\nType=wayland\nClass=user\nActive=yes\nLockedHint=no\n";
        assert!(active_local_wayland(session, 1200));
        assert!(!active_local_wayland(session, 1201));
        for (key, value) in [
            ("Remote=no", "Remote=yes"),
            ("Type=wayland", "Type=tty"),
            ("Seat=seat0", "Seat=seat1"),
            ("Class=user", "Class=greeter"),
            ("Active=yes", "Active=no"),
            ("LockedHint=no", "LockedHint=yes"),
            ("LockedHint=no", ""),
        ] {
            assert!(!active_local_wayland(&session.replace(key, value), 1200));
        }
    }

    #[test]
    fn labwc_output_selects_the_connected_panel_for_grim() {
        let fixture = "HDMI-A-1 \"Test Panel\"\n  Enabled: yes\n  Modes:\n    800x480 px, 60.000000 Hz (current)\n  Position: 0,0\n  Transform: normal\n  Scale: 1.000000\n";
        let monitors = super::super::wlroots::parse_wlr_randr_output(fixture);
        let output = super::super::resolve_target_monitor(&monitors, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            (output.width, output.height, output.refresh_hz),
            (800, 480, 60)
        );
        assert_eq!(
            super::super::hyprland::build_grim_args(Some(output)),
            ["-t", "ppm", "-o", "HDMI-A-1", "-"]
        );
    }
}
