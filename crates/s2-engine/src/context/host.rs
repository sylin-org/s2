use super::*;

impl S2Engine {
    pub(super) fn read_host(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.host" => Ok(S2Response::HostRollup(assemble_this_rollup(
                self.adapter.as_ref(),
            )?)),
            "system.host.uptime" => self.value(path, json!(self.adapter.host_facts()?.uptime_secs)),
            "system.host.card" => {
                let policy = self.policy();
                let mut card = assemble_machine_card_with_policy(
                    self.adapter.as_ref(),
                    CardMode::Local,
                    0,
                    &policy,
                )?;
                let koi = self.koi_space_summary();
                enrich_machine_card_with_koi(&mut card, &koi);

                if q.is_some() {
                    rows(self.caller_ring, path, &[card], q, details)
                } else {
                    Ok(S2Response::Card(card))
                }
            }
            "system.host.audit" => Ok(S2Response::Doctor(self.run_doctor()?)),

            _ => self
                .adapter
                .namespace_get(path, None)
                .and_then(|r| self.read_report(path, r.value)),
        }
    }
}
