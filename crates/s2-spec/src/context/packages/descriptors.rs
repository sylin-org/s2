use crate::context::meta::resource_descriptor;
use crate::*;
/// Builds the canonical `system.package.*` capability descriptors across imperative,
/// atomic-image (OSTree), and declarative (NixOS) package managers.
pub fn packages_namespace_descriptors(
    backend: &str,
    supports_upgrade: bool,
    supports_install_remove: bool,
) -> Vec<NamespaceDescriptor> {
    let pkg_param = ParamSpec {
        position: 0,
        name: "package".into(),
        value_type: ValueType::String,
        required: true,
        default: None,
        description: "Package name to install or remove (validated against shell metacharacters)."
            .into(),
    };

    let mut out = vec![
        resource_descriptor("system.package.inventory", backend),
        resource_descriptor("system.package.updates", backend),
        resource_descriptor("system.package.suggestion.inventory", backend),
        NamespaceDescriptor {
            value_type: "array".into(),
            ..resource_descriptor("system.package.manager.inventory", backend)
        },
        NamespaceDescriptor {
            value_type: "receipt".into(),
            elevation_required: true,
            ..resource_descriptor("system.package.refresh", backend)
        },
    ];

    if supports_upgrade {
        out.push(NamespaceDescriptor {
            value_type: "receipt".into(),
            elevation_required: true,
            ..resource_descriptor("system.package.upgrade", backend)
        });
    }

    if supports_install_remove {
        out.push(NamespaceDescriptor {
            value_type: "receipt".into(),
            elevation_required: true,
            params: vec![ParamSpec {
                position: 0,
                name: "ids".into(),
                value_type: ValueType::String,
                required: false,
                default: None,
                description:
                    "Space-separated suggestion IDs. Omit to select all eligible suggestions."
                        .into(),
            }],
            ..resource_descriptor("system.package.suggestion.install", backend)
        });
        out.push(NamespaceDescriptor {
            value_type: "receipt".into(),
            elevation_required: true,
            params: vec![pkg_param.clone()],
            ..resource_descriptor("system.package.install", backend)
        });
        out.push(NamespaceDescriptor {
            value_type: "receipt".into(),
            elevation_required: true,
            params: vec![pkg_param],
            ..resource_descriptor("system.package.remove", backend)
        });
    }

    out
}

/// Builds the canonical `system.update.*` capability descriptors (whole-machine software +
/// firmware update status, check, and async orchestrated run).
pub fn update_namespace_descriptors(backend: &str, supports_run: bool) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        resource_descriptor("system.update", backend),
        NamespaceDescriptor {
            value_type: "receipt".into(),
            ..resource_descriptor("system.update.check", backend)
        },
    ];

    if supports_run {
        out.push(NamespaceDescriptor{
value_type:"receipt".into(),
elevation_required:true,
params:vec![
                ParamSpec {
                    position: 0,
                    name: "scope".into(),
                    value_type: ValueType::String,
                    required: false,
                    default: Some("all".into()),
                    description: "Update scope: `all`, `software`, `security`, or `firmware`.".into(),
                },
                ParamSpec {
                    position: 1,
                    name: "reboot".into(),
                    value_type: ValueType::String,
                    required: false,
                    default: Some("never".into()),
                    description: "Post-update reboot policy: `never` (default; flags `reboot_required`) or `if_needed`.".into(),
                },
            ],
..resource_descriptor("system.update.apply",backend)
});
    }

    out
}
