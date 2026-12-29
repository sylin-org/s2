//! Finite subprocesses only. The provider supplies nonblocking readers and
//! configures arguments, environment and platform flags before acquisition.
use std::io::{self, Read};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
/// Zero for a stream means observe only, retaining no bytes.
pub struct Limits {
    pub timeout: Duration,
    pub stdout: usize,
    pub stderr: usize,
}

struct Drain<R> {
    reader: R,
    data: Vec<u8>,
    limit: usize,
    eof: bool,
    truncated: bool,
}

impl<R: Read> Drain<R> {
    fn new(reader: R, limit: usize) -> Self {
        Self {
            reader,
            data: Vec::new(),
            limit,
            eof: false,
            truncated: false,
        }
    }
    fn poll(&mut self, buffer: &mut [u8], mut observe: impl FnMut(&[u8])) -> io::Result<bool> {
        if self.eof {
            return Ok(false);
        }
        match self.reader.read(buffer) {
            Ok(0) => {
                self.eof = true;
                Ok(false)
            }
            Ok(n) => {
                observe(&buffer[..n]);
                let keep = n.min(self.limit - self.data.len());
                self.data.extend_from_slice(&buffer[..keep]);
                self.truncated |= self.limit != 0 && keep < n;
                Ok(true)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

/// The pipe factory must return a sole, nonblocking reader and a blocking
/// child writer. Each pass services both pipes. No reader thread can outlive
/// the deadline when descendants hold the writers open.
pub fn capture<R: Read>(
    command: Command,
    limits: Limits,
    pipe: impl Fn() -> io::Result<(R, Stdio)>,
    cancelled: impl Fn() -> bool,
    observe: impl FnMut(bool, &[u8]),
) -> io::Result<Output> {
    capture_input(command, limits, pipe, cancelled, observe, None)
}

/// Pass a finite serialized request over stdin without shell interpolation,
/// command-line size limits or temporary files. Readers must consume input
/// before spawning descendants.
pub fn capture_input<R: Read>(
    mut command: Command,
    limits: Limits,
    pipe: impl Fn() -> io::Result<(R, Stdio)>,
    cancelled: impl Fn() -> bool,
    mut observe: impl FnMut(bool, &[u8]),
    input: Option<Vec<u8>>,
) -> io::Result<Output> {
    let start = Instant::now();
    let (stdout, out) = pipe()?;
    let (stderr, err) = pipe()?;
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "cancelled before spawn",
        ));
    }
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(out)
        .stderr(err)
        .spawn()?;
    drop(command);
    let writer = input.map(|data| {
        let mut stdin = child.stdin.take().expect("piped stdin");
        std::thread::spawn(move || std::io::Write::write_all(&mut stdin, &data))
    });
    let mut stdout = Drain::new(stdout, limits.stdout);
    let mut stderr = Drain::new(stderr, limits.stderr);
    let mut status = None;
    let mut buffer = [0_u8; 16384];
    let result = (|| loop {
        if cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "command cancelled",
            ));
        }
        let Some(left) = limits.timeout.checked_sub(start.elapsed()) else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "command or inherited pipes timed out",
            ));
        };
        let a = stdout.poll(&mut buffer, |b| observe(false, b))?;
        let b = stderr.poll(&mut buffer, |b| observe(true, b))?;
        if status.is_none() {
            status = child.try_wait()?;
        }
        if let Some(exit) = status
            && stdout.eof
            && stderr.eof
        {
            if stdout.truncated || stderr.truncated {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "capture truncated (stdout={}, stderr={})",
                        stdout.truncated, stderr.truncated
                    ),
                ));
            }
            return Ok(Output {
                status: exit,
                stdout: stdout.data,
                stderr: stderr.data,
            });
        }
        if !a && !b {
            std::thread::sleep(left.min(Duration::from_millis(2)));
        }
    })();
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(writer) = writer {
        let sent = writer
            .join()
            .map_err(|_| io::Error::other("stdin writer failed"))?;
        if result.is_ok() {
            sent?;
        }
    }
    result
}

#[cfg(unix)]
pub fn unix_pipe() -> io::Result<(std::os::unix::net::UnixStream, Stdio)> {
    let (r, w) = std::os::unix::net::UnixStream::pair()?;
    r.set_nonblocking(true)?;
    Ok((r, Stdio::from(std::os::fd::OwnedFd::from(w))))
}

/// A Unix socket pair permits a nonblocking reader without changing the
/// child's blocking output mode or linking a platform library.
#[cfg(unix)]
pub fn unix_capture(
    command: Command,
    limits: Limits,
    observe: impl FnMut(bool, &[u8]),
) -> io::Result<Output> {
    capture(command, limits, unix_pipe, || false, observe)
}

#[cfg(not(unix))]
pub fn unix_capture(_: Command, _: Limits, _: impl FnMut(bool, &[u8])) -> io::Result<Output> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "requires a Unix host",
    ))
}
