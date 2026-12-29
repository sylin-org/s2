use std::process::Command;
use std::time::Duration;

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
    let mut command = Command::new(base_command(program));
    command.args(args);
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
        exit_code: out.status.code(),
        stdout: out.stdout,
        stderr: out.stderr,
    })
}
