//! Run a test that needs exclusive access to process-wide state in its own test binary.
use std::process::Command;

/// The test body runs once in a child, leaving sibling tests free to run concurrently.
pub(crate) fn in_child(module: &str, function: &str) -> bool {
    // libtest names omit the crate prefix. Derive the module so moving a test stays safe.
    let (_, module) = module.split_once("::").unwrap();
    let name = format!("{module}::{function}");
    const KEY: &str = "S2_ISOLATED_TEST";
    if std::env::var(KEY).as_deref() == Ok(&name) {
        return true;
    }

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name])
        .env(KEY, &name)
        .output()
        .expect("start isolated test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{name} did not pass in isolation\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}
