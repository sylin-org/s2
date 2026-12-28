//! Bounded output and deadline for short-lived media helpers.
use std::{
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
pub fn executable(name: &str) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALBASE")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/usr/local".into());
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain([
            local.join("bin"),
            local.join("sbin"),
            "/usr/local/bin".into(),
            "/usr/local/sbin".into(),
            "/usr/bin".into(),
            "/usr/sbin".into(),
            "/run/current-system/profile/bin".into(),
            "/run/current-system/sw/bin".into(),
            "/bin".into(),
            "/sbin".into(),
        ])
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| {
            let Ok(meta) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            meta.is_file()
        })
}
pub(super) fn command_in_path(name: &str) -> bool {
    executable(name).is_some()
}
pub(super) fn program(name: &str) -> PathBuf {
    executable(name).unwrap_or_else(|| name.into())
}
pub(super) fn run_cmd_capture_bounded(
    name: &str,
    args: &[&str],
    timeout: Duration,
    max: usize,
) -> Result<CmdOutput, String> {
    let mut cmd = Command::new(program(name));
    cmd.args(args);
    run_prepared_capture_bounded(cmd, name, timeout, max)
}
pub struct CmdOutput {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub fn run_prepared_capture_bounded(
    mut cmd: Command,
    program: &str,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    // A short-lived capture helper may finish within a single polling tick.
    // Wake on stdout EOF, but still enforce the deadline if it closes early.
    let (done, wake) = std::sync::mpsc::channel();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.take(max_stdout_bytes as u64).read_to_end(&mut buf);
        }
        let _ = done.send(());
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.take(64 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(format!(
                        "`{program}` timed out after {}ms",
                        timeout.as_millis()
                    ));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                match wake.recv_timeout(remaining.min(Duration::from_millis(8))) {
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        thread::sleep(remaining.min(Duration::from_micros(250)));
                    }
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(format!("failed waiting for `{program}`: {e}"));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();

    Ok(CmdOutput {
        success: status.success(),
        stdout,
        stderr,
    })
}
