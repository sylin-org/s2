use crate::catalog::Shape;
use crate::*;
pub fn resource_descriptor(path: &str, backend: &str) -> NamespaceDescriptor {
    let n = Catalog::lookup(path).expect("declared resource");
    let kind = match n.shape {
        Shape::Root => NamespaceKind::Subtree,
        Shape::Inventory | Shape::Table => NamespaceKind::Collection,
        Shape::Stream => NamespaceKind::Stream,
        Shape::Action => NamespaceKind::Action,
        _ => NamespaceKind::Property,
    };
    let access = match n.shape {
        Shape::Control => NamespaceAccess::Rw,
        Shape::Action => NamespaceAccess::Exec,
        _ => NamespaceAccess::Ro,
    };
    let mut names: Vec<String> = Catalog::MODULES
        .iter()
        .flat_map(|m| m.monikers)
        .map(|m| (m.alias, m.canonical_prefix))
        .filter_map(|(head, root)| {
            let tail = n.path.strip_prefix(root)?;
            (tail.is_empty() || tail.starts_with(['.', '/'])).then(|| format!("{head}{tail}"))
        })
        .collect();
    if names.is_empty() {
        names.push(n.path.trim_start_matches("system.").to_owned());
    }
    names.sort_by_key(String::len);
    let example = format!(
        "s2 {}{}",
        match n.shape {
            Shape::Stream => "watch ",
            Shape::Action => "describe ",
            _ => "",
        },
        names.first().map(String::as_str).unwrap_or(n.path)
    );
    NamespaceDescriptor {
        actions: Vec::new(),
        namespace: n.path.into(),
        monikers: names.join(","),
        kind,
        access,
        sensitivity: n.sensitivity,
        exposure: String::new(),
        availability: CapabilityAvailability::available(),
        value_type: if n.value_type.eq_ignore_ascii_case("ref") {
            format!("ref({}.inventory)", n.path.rsplit_once('.').unwrap().0)
        } else {
            n.value_type.into()
        },
        backend: backend.into(),
        summary: n.summary.into(),
        elevation_required: n.elevation == crate::catalog::ElevationHint::MachineAdmin
            || n.ops
                .iter()
                .any(|op| op.elevation == crate::catalog::ElevationHint::MachineAdmin),
        example,
        params: crate::catalog::parameters(n.params),
        ops: n.ops.iter().map(|op| op.descriptor()).collect(),
        item_properties: Vec::new(),
    }
}
/// Builds the canonical `system.events` capability descriptor (streamable, read-only).
pub fn system_events_descriptor(backend: &str) -> NamespaceDescriptor {
    resource_descriptor("system.events", backend)
}
