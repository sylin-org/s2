use crate::lifecycle::{CREATE_NO_WINDOW, SUBPROCESS_TIMEOUT, run_bounded_command};
use crate::{HOST_LABEL, elapsed_ms};
use s2_engine::S2Error;
use s2_spec::NamespaceReceipt;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Instant;

pub const SUBSTRATE_BACKEND: &str = "windows/schtasks";

const SCHEDULED_TASK_NAME: &str = "S2Daemon";
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Detects whether the `S2Daemon` Windows Scheduled Task is registered to supervise S².
pub fn detect_substrate_supervisor() -> (String, bool) {
    if run_bounded_command(
        "schtasks",
        &["/Query", "/TN", SCHEDULED_TASK_NAME],
        SUBPROCESS_TIMEOUT,
    ) {
        ("windows-schtasks (S2Daemon)".into(), true)
    } else {
        ("foreground".into(), false)
    }
}

/// Restarts the S² substrate daemon via the `S2Daemon` Windows Scheduled Task, spawning a
/// detached helper so the HTTP `200 OK` receipt flushes cleanly before termination.
pub fn execute_substrate_restart(
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let (supervisor, supported) = detect_substrate_supervisor();
    if !supported {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: HOST_LABEL.into(),
            reason: "S² is running in foreground mode without the `S2Daemon` Windows Scheduled Task supervisor".into(),
            siblings: vec!["system.substrate".into()],
        });
    }

    let self_pid = std::process::id();
    let cmd_script = format!(
        "timeout /T 1 /NOBREAK >NUL & taskkill /F /PID {self_pid} >NUL 2>&1 & schtasks /Run /TN {SCHEDULED_TASK_NAME} >NUL 2>&1"
    );
    let native_action = format!("cmd.exe /C {cmd_script}");

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: SUBSTRATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: Some(serde_json::json!({ "pid": self_pid, "supervisor": supervisor })),
            current: Some(serde_json::json!({ "supervisor": supervisor, "restarting": true })),
            message: format!(
                "Dry-run plan: would restart S² substrate (PID {self_pid}) via `{supervisor}` after a 1s receipt flush delay."
            ),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get substrate".into()),
        });
    }

    if !elevated {
        return Err(S2Error::Adapter(
            "elevation required: restarting the `S2Daemon` Scheduled Task requires an Administrator token; re-run from an elevated terminal or service".into(),
        ));
    }

    let mut cmd = Command::new("cmd.exe");
    cmd.args(["/C", &cmd_script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);

    cmd.spawn().map_err(|e| {
        S2Error::Adapter(format!(
            "failed to spawn detached restart helper for `{SCHEDULED_TASK_NAME}`: {e}"
        ))
    })?;

    Ok(NamespaceReceipt {
        namespace: "system.substrate.restart".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: SUBSTRATE_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: elapsed_ms(t0),
        previous: Some(serde_json::json!({ "pid": self_pid, "supervisor": supervisor })),
        current: Some(serde_json::json!({ "supervisor": supervisor, "restarting": true })),
        message: format!(
            "Scheduled detached S² substrate restart (PID {self_pid}) via `{supervisor}` in 1s."
        ),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get substrate".into()),
    })
}
