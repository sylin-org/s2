//! Shared only by workspace unit tests. A reused PID must not reuse old test data.
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn unique_path(name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("s2-{}-{id}-{name}", std::process::id()));
        if !path.try_exists().expect("check temporary test path") {
            return path;
        }
    }
}
