use crate::context::meta::resource_descriptor;
use crate::*;
/// Builds the canonical `system.package.*` capability descriptors across imperative,
/// atomic-image (OSTree), and declarative (NixOS) package managers.
pub fn packages_namespace_descriptors(
    backend: &str,
    supports_upgrade: bool,
    supports_install_remove: bool,
    pinned_backend: Option<&str>,
) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        resource_descriptor("system.package.inventory", backend),
        resource_descriptor("system.package.updates", backend),
        resource_descriptor("system.package.suggestion.inventory", backend),
        resource_descriptor("system.package.manager.inventory", backend),
        resource_descriptor("system.package.refresh", backend),
    ];

    if let Some(provider) = pinned_backend {
        out.push(resource_descriptor(
            "system.package.updates.install",
            provider,
        ));
    }
    if supports_upgrade {
        out.push(resource_descriptor("system.package.upgrade", backend));
    }

    if supports_install_remove {
        out.push(resource_descriptor(
            "system.package.suggestion.install",
            backend,
        ));
        out.push(resource_descriptor("system.package.install", backend));
        out.push(resource_descriptor("system.package.remove", backend));
    }

    out
}

/// Builds the canonical `system.update.*` capability descriptors (whole-machine software +
/// firmware update status, check, and async orchestrated run).
pub fn update_namespace_descriptors(backend: &str, supports_run: bool) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        resource_descriptor("system.update", backend),
        resource_descriptor("system.update.check", backend),
    ];

    if supports_run {
        out.push(resource_descriptor("system.update.install", backend));
    }

    out
}
