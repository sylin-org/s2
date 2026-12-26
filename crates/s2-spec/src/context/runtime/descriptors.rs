use crate::context::meta::resource_descriptor;
use crate::*;
/// Builds the canonical `system.session.*` capability descriptors (`session.uptime` and optional `session.lock`).
pub fn session_namespace_descriptors(
    backend: &str,
    lock_supported: bool,
) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        resource_descriptor("system.session", backend),
        resource_descriptor("system.session.uptime", backend),
    ];

    if lock_supported {
        out.push(NamespaceDescriptor {
            value_type: "receipt".into(),
            ..resource_descriptor("system.session.lock", backend)
        });
    }

    out
}

/// Builds the canonical `system.substrate.*` capability descriptors (S² daemon metadata, uptime, and supervisor restart).
pub fn substrate_namespace_descriptors(
    backend: &str,
    restart_supported: bool,
) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        resource_descriptor("system.substrate", backend),
        resource_descriptor("system.substrate.uptime", backend),
    ];

    if restart_supported {
        out.push(NamespaceDescriptor {
            value_type: "receipt".into(),
            elevation_required: true,
            ..resource_descriptor("system.substrate.restart", backend)
        });
    }

    out
}
