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

pub(crate) fn task() -> Option<String> {
    let sid = Command::new(r"C:\Windows\System32\whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let csv = String::from_utf8_lossy(&o.stdout);
            let sid = csv.trim().rsplit(',').next()?.trim_matches('"');
            (sid.starts_with("S-1-")
                && sid
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'S')))
            .then(|| format!("S2-{sid}"))
        });
    sid.into_iter()
        .chain(["S2-Machine".to_owned(), SCHEDULED_TASK_NAME.to_owned()])
        .find(|task| run_bounded_command("schtasks", &["/Query", "/TN", task], SUBPROCESS_TIMEOUT))
}

pub fn detect_substrate_supervisor() -> (String, bool) {
    task().map_or_else(
        || ("foreground".into(), false),
        |t| (format!("windows-schtasks ({t})"), true),
    )
}

/// Restarts the S² substrate daemon via the S² Windows Scheduled Task, spawning a
/// detached helper so the HTTP `200 OK` receipt flushes cleanly before termination.
pub fn execute_substrate_restart(
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let t0 = Instant::now();
    let Some(name) = task() else {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: HOST_LABEL.into(),
            reason:
                "S² is running in foreground mode without the S² Windows Scheduled Task supervisor"
                    .into(),
            siblings: vec!["system.substrate".into()],
        });
    };
    let supervisor = format!("windows-schtasks ({name})");
    let machine = !name.starts_with("S2-S-1-");
    let self_pid = std::process::id();
    let cmd_script = format!(
        "timeout /T 1 /NOBREAK >NUL & taskkill /F /PID {self_pid} >NUL 2>&1 & schtasks /Run /TN {name} >NUL 2>&1"
    );
    let native_action = format!("cmd.exe /C {cmd_script}");

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: SUBSTRATE_BACKEND.into(),
            elevation_required: machine,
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

    if machine && !elevated {
        return Err(S2Error::Adapter(
            "elevation required: restarting the S² Scheduled Task requires an Administrator token; re-run from an elevated terminal or service".into(),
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
            "failed to spawn detached restart helper for `{name}`: {e}"
        ))
    })?;

    Ok(NamespaceReceipt {
        namespace: "system.substrate.restart".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
        backend: SUBSTRATE_BACKEND.into(),
        elevation_required: machine,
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
