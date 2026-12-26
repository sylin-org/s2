use s2_engine::S2Error;
use s2_spec::NamespaceReceipt;
use serde_json::json;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Canonical capability backend identifier for FreeBSD `system.substrate.*`.
pub const SUBSTRATE_BACKEND: &str = "freebsd/rc.d";

/// Path to the managed FreeBSD `rc.d` script for the S² daemon.
pub const RC_D_S2_PATH: &str = "/usr/local/etc/rc.d/s2";

/// Detects whether S² is supervised by FreeBSD `rc.d` (`/usr/local/etc/rc.d/s2`).
pub fn detect_substrate_supervisor() -> (String, bool) {
    detect_substrate_supervisor_at(Path::new(RC_D_S2_PATH))
}

fn detect_substrate_supervisor_at(rc_script: &Path) -> (String, bool) {
    if rc_script.is_file() {
        ("rc.d (s2)".to_owned(), true)
    } else {
        ("foreground".to_owned(), false)
    }
}

/// Plans (`dry_run = true`) or spawns a detached 500ms-delayed `service s2 restart`
/// when `/usr/local/etc/rc.d/s2` is installed.
pub fn execute_substrate_restart(
    elevated: bool,
    dry_run: bool,
) -> Result<NamespaceReceipt, S2Error> {
    let rc_present = Path::new(RC_D_S2_PATH).is_file();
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
        return Ok(NamespaceReceipt {
            namespace: "system.substrate.restart".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "elevation_required".into(),
            backend: SUBSTRATE_BACKEND.into(),
            elevation_required: true,
            elapsed_ms: 0,
            previous: None,
            current: None,
            message:
                "Elevation required: run as root or via sudo/doas to execute `service s2 restart`."
                    .into(),
            native_action: Some(native_action),
            inspect_cmd: Some("s2 get substrate".into()),
        });
    }

    let _ = std::thread::Builder::new()
        .name("s2-substrate-restart".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            let _ = Command::new("service")
                .args(["s2", "restart"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        });

    Ok(NamespaceReceipt {
        namespace: "system.substrate.restart".into(),
        verb: "run".into(),
        dry_run: false,
        outcome: "applied".into(),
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
