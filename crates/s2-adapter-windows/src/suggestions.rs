use crate::{packages, storage};
use s2_spec::{BusFamily, PackageSuggestion};
use std::{env, path::PathBuf};

fn has_smartctl() -> bool {
    env::var_os("PATH")
        .is_some_and(|paths| env::split_paths(&paths).any(|p| p.join("smartctl.exe").is_file()))
        || ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
            .iter()
            .filter_map(env::var_os)
            .any(|dir| {
                PathBuf::from(dir)
                    .join("smartmontools/bin/smartctl.exe")
                    .is_file()
            })
}

fn supports_smart(bus: BusFamily, removable: bool) -> bool {
    !removable && matches!(bus, BusFamily::sata | BusFamily::nvme)
}

pub(super) fn hardware() -> Vec<PackageSuggestion> {
    if has_smartctl()
        || !storage::collect_storage_volumes()
            .is_ok_and(|volumes| volumes.iter().any(|v| supports_smart(v.bus, v.removable)))
    {
        return Vec::new();
    }
    vec![PackageSuggestion {
        id: "disk-health".into(),
        name: "smartmontools.smartmontools".into(),
        manager: "winget".into(),
        category: "storage".into(),
        capability: "storage".into(),
        benefit: "extend".into(),
        helper: "smartctl".into(),
        reason: "A fixed SATA or NVMe volume is present. Inspect SMART health and error logs."
            .into(),
        installable: packages::find_winget_exe().is_some(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_virtual_unknown_and_removable_storage() {
        assert!(supports_smart(BusFamily::nvme, false));
        assert!(supports_smart(BusFamily::sata, false));
        assert!(!supports_smart(BusFamily::virtual_bus, false));
        assert!(!supports_smart(BusFamily::unknown, false));
        assert!(!supports_smart(BusFamily::sata, true));
    }
}
