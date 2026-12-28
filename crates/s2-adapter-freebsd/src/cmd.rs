use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
pub(crate) const CMD_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAX_STDOUT: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct CmdOutput {
    pub(crate) success: bool,
    pub(crate) exit_code: Option<i32>,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

impl CmdOutput {
    pub(crate) fn stdout_string(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub(crate) fn stderr_string(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

// Minimal service environments omit /sbin. Host, memory and identity all
// depend on the base system's sysctl, even on a loopback-only server.
fn base_command(name: &str) -> &str {
    match name {
        "sysctl" => "/sbin/sysctl",
        _ => name,
    }
}

#[test]
fn sysctl_does_not_depend_on_service_path() {
    assert_eq!(base_command("sysctl"), "/sbin/sysctl");
    assert_eq!(base_command("pkg"), "pkg");
}

/// Checks for a base command or an executable on PATH.
pub(crate) fn command_in_path(name: &str) -> bool {
    if base_command(name) != name {
        return std::path::Path::new(base_command(name)).is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        if dir.join(name).is_file() {
            return true;
        }
    }
    false
}

/// Executes a subprocess with strict wall-clock timeout and bounded stdout/stderr capture.
pub(crate) fn run_cmd_capture(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<CmdOutput, String> {
    run_cmd_capture_bounded(program, args, timeout, DEFAULT_MAX_STDOUT)
}

pub(crate) fn run_cmd_capture_bounded(
    program: &str,
    args: &[&str],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let mut child = Command::new(base_command(program))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.take(max_stdout_bytes as u64).read_to_end(&mut buf);
        }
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
                thread::sleep(Duration::from_millis(8));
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
        exit_code: status.code(),
        stdout,
        stderr,
    })
}
