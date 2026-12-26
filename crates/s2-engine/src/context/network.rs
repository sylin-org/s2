use super::*;

impl S2Engine {
    pub(super) fn read_network(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.peer.inventory" => {
                let query = q.unwrap_or_default();
                let domain = ResourcePath::resolve(name).unwrap();
                let policy = self.policy();
                let ring = self.caller_ring;
                let rows = self.fleet.discover_cards()?;
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }
            "system.network.socket.inventory" => {
                let query = q.unwrap_or_default();
                let domain = ResourcePath::resolve(name).unwrap();
                let policy = self.policy();
                let ring = self.caller_ring;
                let rows = self.adapter.sockets()?;
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }

            _ => Err(err(path, "Unsupported read")),
        }
    }
}
