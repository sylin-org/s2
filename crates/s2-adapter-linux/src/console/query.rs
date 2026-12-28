use crate::capabilities::capability_unavailable;
use crate::probe::LinuxNamespaceProbe;
use s2_engine::S2Error;
use s2_spec::{
    NamespaceAccess, NamespaceKind, NamespacePath, NamespaceReadReport, NamespaceSensitivity,
    NamespaceValue,
};
use serde_json::json;
use std::collections::BTreeMap;

pub(crate) fn get_console_namespace_from(
    probe: &LinuxNamespaceProbe,
    host: &str,
    path: &NamespacePath,
    mime_hint: Option<&str>,
    dev_root: &std::path::Path,
    sys_root: &std::path::Path,
) -> Result<NamespaceReadReport, S2Error> {
    if (path.canonical == "system.console.screen" && path.item_key.is_none())
        || (path.collection.as_deref() == Some("system.console")
            && path.item_key.is_some()
            && path.member.as_deref() == Some("screen"))
    {
        let screen =
            crate::console::read_console_screen_from(dev_root, sys_root, path.item_key.as_deref())
                .map_err(|e| crate::console::attach_host(e, host))?;
        return Ok(crate::console::console_screen_to_read_report(
            path, screen, mime_hint,
        ));
    }

    if path.canonical == "system.console.inventory" && path.item_key.is_none() {
        let vts = crate::console::list_console_vts_from(dev_root, sys_root)
            .map_err(|e| crate::console::attach_host(e, host))?;
        let active_id = vts
            .iter()
            .find(|v| v.active)
            .map(|v| v.id.clone())
            .unwrap_or_default();
        let mut entries = BTreeMap::new();
        entries.insert("count".into(), json!(vts.len()));
        entries.insert("active".into(), json!(active_id));
        entries.insert("vts".into(), json!(vts));
        return Ok(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Collection,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: crate::console::CONSOLE_BACKEND.to_owned(),
            value: NamespaceValue::Subtree { entries },
        });
    }

    if path.collection.as_deref() == Some("system.console")
        && let Some(key) = path.item_key.as_deref()
        && path.member.is_none()
    {
        let vts = crate::console::list_console_vts_from(dev_root, sys_root)
            .map_err(|e| crate::console::attach_host(e, host))?;
        let target_idx = crate::console::parse_vt_key(key);
        let Some(vt) = vts.into_iter().find(|v| {
            v.id.eq_ignore_ascii_case(key) || target_idx.is_some_and(|idx| v.index == idx)
        }) else {
            return Err(S2Error::NotFound {
                domain: "console".to_owned(),
                id: key.to_owned(),
            });
        };
        let mut entries = BTreeMap::new();
        entries.insert("id".into(), json!(vt.id));
        entries.insert("index".into(), json!(vt.index));
        entries.insert("active".into(), json!(vt.active));
        entries.insert("cols".into(), json!(vt.cols));
        entries.insert("rows".into(), json!(vt.rows));
        entries.insert("cursor_x".into(), json!(vt.cursor_x));
        entries.insert("cursor_y".into(), json!(vt.cursor_y));
        entries.insert("unicode".into(), json!(vt.unicode));
        entries.insert("readable".into(), json!(vt.readable));
        entries.insert("device_path".into(), json!(vt.device_path));
        return Ok(NamespaceReadReport {
            namespace: path.canonical.clone(),
            kind: NamespaceKind::Property,
            access: NamespaceAccess::Ro,
            sensitivity: NamespaceSensitivity::Public,
            backend: crate::console::CONSOLE_BACKEND.to_owned(),
            value: NamespaceValue::Subtree { entries },
        });
    }

    Err(capability_unavailable(
        probe,
        host,
        &path.canonical,
        format!(
            "console capability `{}` is not registered on this host",
            path.canonical
        ),
    ))
}
