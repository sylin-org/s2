//! Network resource contracts.
mod model;
pub use model::*;

use crate::PolicyVerb::*;
use crate::catalog::*;

#[rustfmt::skip]
pub const MODULE: ContextModule = ContextModule {
    bindings: &[],
    name: "network",
    nodes: &[
        node("system.peer", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Observer's discovery status and counts. Discovery can include the observer."),
        node("system.peer.inventory", Shape::Inventory, &[Read], "MachineCard", Access::Shared, Some(crate::catalog::bind::<crate::MachineCard>()), "Discovered cards with trust, provenance, capability and route evidence. A label alone cannot authenticate a peer.").with_fields(super::host::machine_card_field).watch(WatchContract::new(WatchKind::Keyed)).columns(&["id","trust","os","arch","cpu_cores","dram_mb","vram_mb","storage_gb","health","anomalies","address","port","mode"]),
        node("system.network.socket", Shape::Root, &[Read], "object", Access::Shared, Some(crate::catalog::bind::<crate::context::meta::InventorySummary>()), "Listener and wildcard counts."),
        node("system.network.socket.inventory", Shape::Inventory, &[Read], "SocketBinding", Access::Shared, Some(crate::catalog::bind::<crate::SocketBinding>()), "Binding ID, owner, protocol, endpoint and exposure. Encode native IDs containing punctuation losslessly.").with_fields(socket_binding_field).setup(&["privileges.socket_pids"]).watch(WatchContract::new(WatchKind::Keyed)).columns(&["protocol","local_addr","port","state","exposure","pid","process_name"]),
    ],
    monikers: &[
        moniker("socket", "system.network.socket"),
    ],
};

fn socket_binding_field(name: &str) -> (bool, &'static str) {
    match name {
        "id" => (false, "Composite socket endpoint key"),
        "protocol" => (false, "Transport protocol (tcp | udp)"),
        "local_addr" => (false, "Bound local IPv4 or IPv6 address"),
        "port" => (false, "Local TCP/UDP port number"),
        "state" => (false, "Socket state (listen | established | bound | other)"),
        "pid" => (
            false,
            "Owning OS process ID (null when hidden from an unprivileged caller)",
        ),
        "process_name" => (false, "Correlated executable name owning the socket"),
        "exposure" => (
            true,
            "Synthesized network reachability (loopback | lan | wildcard | public)",
        ),
        _ => (false, "Socket binding attribute"),
    }
}
