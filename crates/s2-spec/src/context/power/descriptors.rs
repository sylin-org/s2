use crate::context::meta::resource_descriptor;
use crate::*;
/// Builds the canonical `system.power.*` capability descriptors (power status, reboot-required,
/// WoL NIC inventory, reboot/shutdown/suspend/cancel, and Wake-on-LAN).
pub fn power_namespace_descriptors(
    backend: &str,
    supports_suspend: bool,
) -> Vec<NamespaceDescriptor> {
    let mut out = vec![
        resource_descriptor("system.power", backend),
        resource_descriptor("system.power.source", backend),
        resource_descriptor("system.power.policy", backend),
        resource_descriptor("system.power.policy.awake", backend),
        resource_descriptor("system.power.policy.restore", backend),
        resource_descriptor("system.condition.inventory", backend),
        resource_descriptor("system.power.coverage", backend),
        resource_descriptor("system.thermal.readings", backend),
        resource_descriptor("system.power.battery.inventory", backend),
        resource_descriptor("system.diagnostics", backend),
        resource_descriptor("system.power.inhibitors", backend),
        resource_descriptor("system.power.readiness", backend),
        resource_descriptor("system.power.history", backend),
        resource_descriptor("system.power.reboot_required", backend),
        resource_descriptor("system.power.wake_on_lan.inventory", backend),
        resource_descriptor("system.power.reboot", backend),
        resource_descriptor("system.power.shutdown", backend),
    ];

    if supports_suspend {
        out.push(resource_descriptor("system.power.suspend", backend));
    }

    out.push(resource_descriptor("system.power.cancel", backend));

    out.push(resource_descriptor("system.power.wake", "s2/wol-udp"));

    out
}
