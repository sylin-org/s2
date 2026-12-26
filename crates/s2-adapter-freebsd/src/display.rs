//! VA-API profile evidence from a DRM render node. The caller owns
//! the shared diagnostic deadline. No compositor or framebuffer is opened.
use s2_spec::DiagnosticReading;
use std::path::Path;

pub(crate) fn collect_profiles(
    id: &str,
    device: &str,
    run: impl FnOnce(&str, &[&str]) -> Option<String>,
    rows: &mut Vec<DiagnosticReading>,
) {
    let va = "/usr/local/bin/vainfo";
    if Path::new(va).is_file() {
        let text = run(va, &["--display", "drm", "--device", device]).unwrap_or_default();
        s2_engine::diagnostics::profiles(id, &text, rows);
    }
}
