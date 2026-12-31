//! Host resource contracts.
mod model;
pub use model::*;

use crate::PolicyVerb::*;
use crate::catalog::*;
const HOST_NAME_PARAMS: &[StaticParam] = &[StaticParam {
    name: "hostname",
    value_type: ParamType::Host,
    required: true,
    default: None,
    description: "RFC-1123 hostname label (1..=63 ASCII letters, digits, and hyphens)",
}];
#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    bindings: &[],
    name: "host",
    nodes: &[
        node("system.host", Shape::Root, &[Read], "HostRollup", Access::Shared, None, "Host facts, coverage, totals, exposure, health and findings. A leading this stays a scope."),
        node("system.host.name", Shape::Control, &[Read,Write], "string", Access::Privileged, None, "Host label with existing privilege and reboot semantics.").params(HOST_NAME_PARAMS).admin().native(),
        node("system.host.uptime", Shape::Read, &[Read], "seconds", Access::Shared, None, "Kernel uptime. Keep login and daemon clocks distinct.").inherit("system.session"),
        node("system.host.card", Shape::Root, &[Read], "MachineCard", Access::Shared, Some(crate::catalog::bind::<crate::MachineCard>()), "Current host’s compact discovery projection.").with_fields(machine_card_field),
        node("system.host.audit", Shape::Root, &[Read], "DoctorReport", Access::Shared, None, "Preserve finding IDs, severities, evidence and recommendations."),
    ],
    monikers: &[
        moniker("hostname", "system.host.name"),
        moniker("card", "system.host.card"),
        moniker("doctor", "system.host.audit"),
    ],
};

mod descriptors;
pub use descriptors::*;

pub(super) fn machine_card_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (false, "Host identifier / hostname (O(1) key)"),
        "address" => (false, "Peer IPv4 address ('127.0.0.1' locally)"),
        "port" => (
            false,
            "HTTP API port (0 locally when not serving, e.g. 7722 for peers)",
        ),
        "os" => (false, "Normalized OS family ('windows' | 'linux')"),
        "distro" => (
            false,
            "Compact OS / distribution label (e.g. 'Windows 11 Pro', 'CachyOS')",
        ),
        "arch" => (false, "CPU architecture ('x86_64', 'i686', 'aarch64')"),
        "init" => (
            false,
            "Service manager ('scm', 'systemd', 'openrc', 'runit', 'rc.d', 'unknown')",
        ),
        "mode" => (false, "Access posture ('local' | 'ro' | 'rw')"),
        "cpu_brand" => (false, "CPU model string"),
        "cpu_cores" => (false, "Physical CPU core count"),
        "cpu_threads" => (false, "Logical CPU thread count"),
        "dram_mb" => (false, "Total physical DRAM in MiB"),
        "gpu" => (false, "Primary GPU adapter name or 'none'"),
        "vram_mb" => (
            false,
            "Total dedicated GPU VRAM in MiB (0 when integrated/headless)",
        ),
        "storage_gb" => (false, "Total mounted storage capacity in GiB"),
        "storage_buses" => (
            false,
            "Sorted unique storage bus tags (e.g. 'nvme,sata,usb')",
        ),
        "caps" => (false, "Array of active S² capability tags"),
        "health" => (
            true,
            "High-level health verdict ('ok' | 'attention' | 'indeterminate')",
        ),
        "anomalies" => (true, "Active doctor anomaly count"),
        "coverage" => (
            true,
            "Observation coverage state ('available' | 'partial' | 'stale' | 'unavailable')",
        ),
        "trust" => (
            true,
            "Cryptographic or local trust provenance ('verified' | 'ambient' | 'local')",
        ),
        "https_url" => (
            true,
            "Optional MeshHttps URL when mapped via a local Koi proxy route",
        ),
        _ => (false, "MachineCard attribute"),
    }
}
