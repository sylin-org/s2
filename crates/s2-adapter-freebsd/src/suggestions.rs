use crate::cmd::command_in_path;
use s2_spec::PackageSuggestion;
use std::path::Path;

fn device(dir: &str, prefixes: &[&str]) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            prefixes.iter().any(|p| {
                name.strip_prefix(p)
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            })
        })
}

fn recommend(
    disk: bool,
    render: bool,
    pkg: bool,
    has: impl Fn(&str) -> bool,
) -> Vec<PackageSuggestion> {
    let mut rows = Vec::new();
    if disk && !has("smartctl") {
        rows.push(PackageSuggestion {
            id: "disk-health".into(),
            name: "smartmontools".into(),
            manager: "pkg".into(),
            category: "storage".into(),
            capability: "storage".into(),
            benefit: "extend".into(),
            helper: "smartctl".into(),
            installable: pkg,
            reason: "An ATA or NVMe disk is present. Inspect SMART health and error logs.".into(),
        });
    }
    if render && !has("vainfo") {
        rows.push(PackageSuggestion {
            id: "video-profiles".into(),
            name: "libva-utils".into(),
            manager: "pkg".into(),
            category: "acceleration".into(),
            capability: "devices".into(),
            benefit: "extend".into(),
            helper: "vainfo".into(),
            installable: pkg,
            reason: "A DRM render node is present. Check VA-API video profiles and driver support."
                .into(),
        });
    }
    rows
}

pub(super) fn hardware() -> Vec<PackageSuggestion> {
    recommend(
        device("/dev", &["ada", "nda", "nvd"]),
        device("/dev/dri", &["renderD"]),
        command_in_path("pkg"),
        |name| {
            command_in_path(name)
                || ["/usr/local/bin", "/usr/local/sbin"]
                    .iter()
                    .any(|d| Path::new(d).join(name).is_file())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_observed_and_missing_tools() {
        assert!(recommend(false, false, true, |_| false).is_empty());
        assert!(recommend(true, true, true, |_| true).is_empty());
        let rows = recommend(true, true, false, |name| name == "vainfo");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "smartmontools");
        assert!(!rows[0].installable);
    }
}
