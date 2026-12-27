//! Bounded command execution shared by desktop and lifecycle providers.
const MAX_CAPTURE_BYTES: usize = 32 * 1024 * 1024;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
pub(crate) const CMD_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct CmdOutput {
    pub(crate) success: bool,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

pub(crate) fn non_empty_env(key: &str) -> Option<String> {
    // Desktop and service fixtures must never probe the operator's configuration.
    if cfg!(test) && matches!(key, "HOME" | "XDG_CONFIG_HOME") {
        return None;
    }
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

pub(crate) fn command_in_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return true;
        }
    }
    false
}

pub(crate) fn run_cmd_capture(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<CmdOutput, String> {
    run_cmd_capture_bounded(program, args, timeout, MAX_CAPTURE_BYTES)
}

pub(crate) fn run_cmd_capture_bounded(
    program: &str,
    args: &[&str],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let owned_env = crate::desktop::display_child_env();
    let env_refs: Vec<(&str, &str)> = owned_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    run_cmd_capture_bounded_with_env(program, args, &env_refs, timeout, max_stdout_bytes)
}

pub(crate) fn run_cmd_capture_bounded_with_env(
    program: &str,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    for (key, val) in extra_env {
        cmd.env(key, val);
    }
    run_prepared_capture_bounded(cmd, program, timeout, max_stdout_bytes)
}

pub(crate) fn run_prepared_capture_bounded(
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

/// Runs a command that reads `input` from stdin and may fork a background daemon (e.g. `wl-copy`,
/// `xclip -i`, `xsel -i`). Redirects stdout/stderr to null so forked daemons never hold pipes open.
pub(crate) fn run_cmd_with_stdin_detached_io(
    program: &str,
    args: &[&str],
    input: &[u8],
    timeout: Duration,
) -> Result<bool, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, val) in crate::desktop::display_child_env() {
        cmd.env(key, val);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let payload = input.to_vec();
    let stdin_pipe = child.stdin.take();
    let writer = thread::spawn(move || {
        if let Some(mut pipe) = stdin_pipe {
            let _ = pipe.write_all(&payload);
            let _ = pipe.flush();
        }
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = writer.join();
                    return Err(format!(
                        "`{program}` timed out after {}ms",
                        timeout.as_millis()
                    ));
                }
                thread::sleep(Duration::from_millis(8));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                return Err(format!("failed waiting for `{program}`: {e}"));
            }
        }
    };

    let _ = writer.join();
    Ok(status.success())
}

#[cfg(unix)]
pub(crate) const IP_ADDR_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(unix)]
pub(crate) const PROBE_CMD_TIMEOUT: Duration = Duration::from_millis(1_500);
