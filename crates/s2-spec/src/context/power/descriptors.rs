use crate::context::meta::resource_descriptor;
use crate::*;
/// Builds the canonical `system.power.*` capability descriptors (power status, reboot-required,
/// WoL NIC inventory, reboot/shutdown/suspend/cancel, and Wake-on-LAN).
pub fn power_namespace_descriptors(
    backend: &str,
    supports_suspend: bool,
) -> Vec<NamespaceDescriptor> {
    let delay_param = ParamSpec {
        position: 0,
        name: "delay".into(),
        value_type: ValueType::String,
        required: false,
        default: Some("2s".into()),
        description:
            "Optional handoff delay before execution (default 2s; e.g. `delay=15s`, `delay=5m`)."
                .into(),
    };
    let wake_param = ParamSpec {
        position: 0,
        name: "target".into(),
        value_type: ValueType::String,
        required: true,
        default: None,
        description: "Target MAC address (`aa:bb:cc:dd:ee:ff`) or cached fleet hostname.".into(),
    };

    let mut out = vec![
        resource_descriptor("system.power", backend),
        resource_descriptor("system.power.source", backend),
        resource_descriptor("system.condition.inventory", backend),
        resource_descriptor("system.power.coverage", backend),
        resource_descriptor("system.thermal.readings", backend),
        resource_descriptor("system.power.battery.inventory", backend),
        resource_descriptor("system.diagnostics", backend),
        resource_descriptor("system.power.inhibitors", backend),
        resource_descriptor("system.power.readiness", backend),
        resource_descriptor("system.power.history", backend),
        resource_descriptor("system.power.reboot_required", backend),
        NamespaceDescriptor {
            value_type: "array".into(),
            ..resource_descriptor("system.power.wake_on_lan.inventory", backend)
        },
        NamespaceDescriptor {
            value_type: "receipt".into(),
            elevation_required: true,
            params: vec![delay_param.clone()],
            ..resource_descriptor("system.power.reboot", backend)
        },
        NamespaceDescriptor {
            value_type: "receipt".into(),
            elevation_required: true,
            params: vec![delay_param],
            ..resource_descriptor("system.power.shutdown", backend)
        },
    ];

    if supports_suspend {
        out.push(NamespaceDescriptor {
            value_type: "receipt".into(),
            ..resource_descriptor("system.power.suspend", backend)
        });
    }

    out.push(NamespaceDescriptor {
        value_type: "receipt".into(),
        elevation_required: true,
        ..resource_descriptor("system.power.cancel", backend)
    });

    out.push(NamespaceDescriptor {
        value_type: "receipt".into(),
        params: vec![wake_param],
        ..resource_descriptor("system.power.wake", "s2/wol-udp")
    });

    out
}
