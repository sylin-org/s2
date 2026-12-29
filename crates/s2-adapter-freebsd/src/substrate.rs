use s2_engine::S2Error;
use s2_spec::NamespaceReceipt;
use serde_json::json;
use std::path::Path;
use std::process::{Command, Stdio};

/// Canonical capability backend identifier for FreeBSD `system.substrate.*`.
pub const SUBSTRATE_BACKEND: &str = "freebsd/rc.d";

/// Path to the managed FreeBSD `rc.d` script for the S² daemon.
use s2_engine::registration::{self as reg, RC_SYSTEM as RC_D_S2_PATH, Scope};

/// Detects whether S² is supervised by FreeBSD `rc.d` (`/usr/local/etc/rc.d/s2`).
pub fn detect_substrate_supervisor() -> (String, bool) {
    if user_script().is_some() {
        return ("rc.d (user s2)".into(), true);
    }
    detect_substrate_supervisor_at(Path::new(RC_D_S2_PATH))
}

fn detect_substrate_supervisor_at(rc_script: &Path) -> (String, bool) {
    if Scope::active() == Some(Scope::Machine) && reg::managed(rc_script).unwrap_or(false) {
        ("rc.d (s2)".to_owned(), true)
    } else {
        ("foreground".to_owned(), false)
    }
}

fn user_script() -> Option<std::path::PathBuf> {
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    let path = home.join(reg::RC_USER);
    (Scope::active() == Some(Scope::User)
        && home.is_absolute()
        && reg::managed(&path).unwrap_or(false))
    .then_some(path)
}

/// Plans (`dry_run = true`) or spawns a detached 500ms-delayed `service s2 restart`
/// when `/usr/local/etc/rc.d/s2` is installed.
pub fn execute_substrate_restart(
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if let Some(path) = user_script() {
        if elevated {
            return Err(S2Error::Adapter(
                "Refusing to run a user script as root".into(),
            ));
        }
        let mut receipt = execute_substrate_restart_with_rc(true, true, true)?;
        receipt.elevation_required = false;
        receipt.native_action = Some(format!("{} restart", path.display()));
        receipt.current = Some(json!({"supervisor":"rc.d (user s2)","delay_ms":500}));
        receipt.message = "Restart user rc.d service after 500ms".into();
        if !dry_run {
            restart(&path, false)?;
            receipt.dry_run = false;
            receipt.outcome = "scheduled".into()
        }
        return Ok(receipt);
    }
    let rc_present = detect_substrate_supervisor_at(Path::new(RC_D_S2_PATH)).1;
    execute_substrate_restart_with_rc(rc_present, elevated, dry_run)
}

/// Testable core for FreeBSD `system.substrate.restart`.
pub fn execute_substrate_restart_with_rc(
    rc_script_present: bool,
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    if !rc_script_present {
        return Err(S2Error::CapabilityUnavailable {
            namespace: "system.substrate.restart".into(),
            host: "freebsd".into(),
            reason: format!(
                "S² is running in foreground mode without a managed FreeBSD rc.d service (`{RC_D_S2_PATH}` not found)"
            ),
            siblings: vec!["system.substrate".into(), "system.substrate.uptime".into()],
        });
    }

    let native_action = "service s2 restart".to_owned();

    if dry_run {
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: true,
            outcome: "planned_dry_run".into(),
            backend: SUBSTRATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: Some(json!({
                "supervisor": "rc.d (s2)",
                "delay_ms": 500,
            })),
            message:
                "Dry-run plan: would restart S² substrate via `rc.d (s2)` (`service s2 restart`, 500ms handoff delay; requires elevation)."
                    .into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get substrate".into()),
        });
    }

    if !elevated {
        return Err(S2Error::Adapter(
            "elevation required to restart the machine service. Run as root via sudo or doas."
                .into(),
        ));
    }
    restart(Path::new("/usr/sbin/service"), true)?;

    Ok(NamespaceReceipt {
        namespace: "system.substrate.restart".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "scheduled".into(),
        backend: SUBSTRATE_BACKEND.into(),
        elevation_required: true,
        elapsed_ms: 0,
        previous: None,
        current: Some(json!({
            "supervisor": "rc.d (s2)",
            "delay_ms": 500,
        })),
        message: "Scheduled S² substrate restart via `rc.d (s2)` in 500ms (`service s2 restart`)."
            .into(),
        native_action: Some(native_action),
        inspect_cmd: Some("s2 get substrate".into()),
    })
}

// daemon(8) creates a new session independent of both the invoking
// terminal and the daemon being restarted. Pass paths as data.
fn restart(exe: &Path, machine: bool) -> Result<(), S2Error> {
    let mut cmd = Command::new("/usr/sbin/daemon");
    cmd.args([
        "-f",
        "--",
        "/bin/sh",
        "-c",
        r#"/bin/sleep 0.5 && exec "$@""#,
        "s2",
    ])
    .arg(exe);
    if machine {
        cmd.arg("s2");
    }
    let status = cmd
        .arg("restart")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| S2Error::Adapter(e.to_string()))?;
    if !status.success() {
        return Err(S2Error::Adapter(format!(
            "daemon failed to detach: {status}"
        )));
    }
    Ok(())
}
