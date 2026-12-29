//! Bounded command execution shared by desktop and lifecycle providers.
const MAX_CAPTURE_BYTES: usize = 32 * 1024 * 1024;
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
pub(crate) const CMD_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct CmdOutput {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub(crate) fn run_prepared_capture_bounded(
    command: Command,
    program: &str,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<CmdOutput, String> {
    let out = s2_engine::finite::unix_capture(
        command,
        s2_engine::finite::Limits {
            timeout,
            stdout: max_stdout_bytes,
            stderr: 65536,
        },
        |_, _| {},
    )
    .map_err(|e| format!("{program} failed ({e})"))?;
    Ok(CmdOutput {
        success: out.status.success(),
        stdout: out.stdout,
        stderr: out.stderr,
    })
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
    crate::sysfs::tool(name).is_some()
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
    let mut cmd = Command::new(crate::sysfs::tool(program).unwrap_or_else(|| program.into()));
    cmd.args(args);
    for (key, val) in extra_env {
        cmd.env(key, val);
    }
    run_prepared_capture_bounded(cmd, program, timeout, max_stdout_bytes)
}

/// Runs a command that reads `input` from stdin and may fork a background daemon (e.g. `wl-copy`,
/// `xclip -i`, `xsel -i`). Redirects stdout/stderr to null so forked daemons never hold pipes open.
pub(crate) fn run_cmd_with_stdin_detached_io(
    program: &str,
    args: &[&str],
    input: &[u8],
    timeout: Duration,
) -> Result<bool, String> {
    let mut cmd = Command::new(crate::sysfs::tool(program).unwrap_or_else(|| program.into()));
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
