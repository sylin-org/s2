use super::*;

impl S2Engine {
    pub(super) fn read_storage(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.storage.volume.inventory" => {
                let query = q.unwrap_or_default();
                let domain = ResourcePath::resolve(name).unwrap();
                let policy = self.policy();
                let ring = self.caller_ring;
                let rows = self.adapter.storage_volumes()?;
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::pool_and_claims,
                    &rows,
                    query,
                    details,
                )
            }
            "system.storage" => {
                let r = assemble_this_rollup(self.adapter.as_ref())?;
                self.value(
                    path,
                    json!({"volumes":r.storage_volumes,"total_gb":r.storage_total_gb,"available_gb":r.storage_available_gb}),
                )
            }
            "system.storage.drive.health" => self.health_read(path, q, details),

            _ => Err(err(path, "Unsupported read")),
        }
    }
}
