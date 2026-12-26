use super::*;

impl S2Engine {
    pub(super) fn read_device(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            having,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.device.inventory" => {
                let query = q.unwrap_or_default();
                let domain = ResourcePath::resolve(name).unwrap();
                let policy = self.policy();
                let ring = self.caller_ring;
                let (mut rows, exports) = self.adapter.devices()?;
                if let Some(h) = having
                    && h.subcollection
                        .eq_ignore_ascii_case("system.device/k.exports")
                {
                    rows = correlate(
                        rows,
                        |d| d.id.clone(),
                        &exports,
                        permit_for_ring(domain, ring, &policy),
                        h,
                        "device_id",
                        "devices.exports",
                    )?;
                }
                finish_permitted_query(
                    permit_for_ring(domain, ring, &policy),
                    domain,
                    Archetype::topology_and_bindings,
                    &rows,
                    query,
                    details,
                )
            }
            "system.device/k.exports" => {
                let mut d = self.adapter.devices()?.1;
                d.retain(|r| Some(&r.device_id) == path.item_key.as_ref());
                rows(self.caller_ring, path, &d, q, details)
            }

            _ => Err(err(path, "Unsupported read")),
        }
    }
}
