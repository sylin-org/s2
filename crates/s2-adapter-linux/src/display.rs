use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespaceReadReport, NamespaceSensitivity, NamespaceValue,
};
use serde_json::json;
use std::collections::BTreeMap;

/// Builds the read-only `system.display.virtual` status report from a passive
/// [`crate::desktop::VirtualDisplayProbe`] and `<sys_root>` DRM snapshot (0% idle load).
pub fn get_virtual_display_namespace_from(
    vd_probe: &crate::desktop::VirtualDisplayProbe,
    sys_root: &std::path::Path,
) -> NamespaceReadReport {
    let drm = crate::desktop::probe_drm_display_power(sys_root);
    let note = if let Some(sleep_hint) = drm.sleep_hint() {
        if vd_probe.available {
            format!(
                "Demand-activated virtual display runtime detected (0% idle load; inactive until started). {sleep_hint}"
            )
        } else {
            format!(
                "{}. {sleep_hint}",
                vd_probe
                    .reason
                    .as_deref()
                    .unwrap_or("No headless virtual display runtime installed")
            )
        }
    } else if vd_probe.available {
        "Demand-activated headless virtual display runtime detected (0% idle load; inactive until started).".to_owned()
    } else {
        vd_probe
            .reason
            .clone()
            .unwrap_or_else(|| {
                "No headless virtual display runtime installed; inspect `s2 setup --check` (`media-virtual-display`).".to_owned()
            })
    };

    let mut entries = BTreeMap::new();
    entries.insert("active".into(), json!(false));
    entries.insert("demand_activated".into(), json!(true));
    entries.insert("available".into(), json!(vd_probe.available));
    entries.insert("backend".into(), json!(vd_probe.backend));
    entries.insert(
        "detected_runtimes".into(),
        json!(vd_probe.detected_runtimes),
    );
    entries.insert("drm_connected_outputs".into(), json!(drm.connected_outputs));
    entries.insert("drm_dpms_sleeping".into(), json!(drm.dpms_sleeping));
    entries.insert("note".into(), json!(note));

    NamespaceReadReport {
        namespace: "system.display.virtual".into(),
        kind: NamespaceKind::Property,
        access: NamespaceAccess::Ro,
        sensitivity: NamespaceSensitivity::Secret,
        backend: vd_probe.backend.clone(),
        value: NamespaceValue::Subtree { entries },
    }
}
