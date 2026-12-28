//! One precedence order for service, interactive and headless paths.
use std::path::PathBuf;

fn resolve(log: bool, mut get: impl FnMut(&str) -> Option<PathBuf>) -> PathBuf {
    let keys = if log {
        ["S2_LOG_DIR", "LOGS_DIRECTORY"]
    } else {
        ["S2_STATE_DIR", "STATE_DIRECTORY"]
    };
    for key in keys {
        if let Some(dir) = get(key).filter(|p| p.is_absolute()) {
            return dir;
        }
    }
    if let Some(home) =
        get(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|p| p.is_absolute())
    {
        return home.join(".s2");
    }
    if cfg!(windows) {
        return get("ProgramData")
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| r"C:\ProgramData".into())
            .join("s2");
    }
    if log {
        "/var/log/s2"
    } else if cfg!(target_os = "freebsd") {
        "/var/db/s2"
    } else {
        "/var/lib/s2"
    }
    .into()
}
pub fn state() -> PathBuf {
    resolve(false, |k| std::env::var_os(k).map(Into::into))
}
pub fn logs() -> PathBuf {
    resolve(true, |k| std::env::var_os(k).map(Into::into))
}
#[test]
fn service_over_home_and_headless_fallback() {
    let root = std::env::current_dir().unwrap();
    for log in [true, false] {
        assert!(resolve(log, |_| None).is_absolute());
        assert_eq!(
            resolve(log, |k| Some(root.join(k))),
            root.join(if log { "S2_LOG_DIR" } else { "S2_STATE_DIR" })
        );
        assert_eq!(
            resolve(log, |k| (!k.starts_with("S2_")).then(|| root.join(k))),
            root.join(if log {
                "LOGS_DIRECTORY"
            } else {
                "STATE_DIRECTORY"
            })
        );
    }
}
