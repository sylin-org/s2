use super::*;

impl S2Engine {
    pub(super) fn rename_host(
        &self,
        namespace: &str,
        args: &[String],
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        let name = crate::intent::HostName::parse(args)?;
        let mut receipt = self.adapter.rename_host(&name, dry)?;
        if !dry && !receipt.dry_run && receipt.outcome == "applied" {
            self.invalidate_machine(MachineChange::Hostname);
            // An unavailable observer cannot undo a committed native mutation.
            self.fleet.invalidate_local(MachineChange::Hostname);
        }
        if dry {
            // Preview is a read. Explain live admission without granting or caching it.
            // Match HTTP/MCP precedence: caller policy first, then the safety lock.
            match crate::admission::check_mutation_policy(
                self,
                namespace,
                PolicyVerb::Write,
                self.caller_ring,
                false,
            ) {
                Err(S2Error::PolicyDenied(denial)) => {
                    receipt
                        .message
                        .push_str(&format!(" Live rename blocked because {}.", denial.message));
                }
                Err(other) => return Err(other),
                Ok(()) if self.caller_read_only => {
                    receipt
                        .message
                        .push_str(" Live rename blocked. This request is read-only.");
                }
                Ok(()) => {}
            }
        }
        Ok(S2Response::NamespaceReceipt(receipt))
    }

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
            "system.host" => Ok(S2Response::HostRollup(assemble_host_rollup(
                self.adapter.as_ref(),
            )?)),
            "system.host.uptime" => self.value(path, json!(self.adapter.host_facts()?.uptime_secs)),
            "system.host.card" => {
                let mut card =
                    self.machine_card(CardMode::Local, 0, std::time::Duration::from_secs(60))?;
                let koi = self.koi_space_summary();
                enrich_machine_card_with_koi(&mut card, &koi);

                if q.is_some() {
                    rows(self.caller_ring, path, &[card], q, details)
                } else {
                    Ok(S2Response::Card(card))
                }
            }
            "system.host.audit" => Ok(S2Response::Doctor(self.run_doctor()?)),

            "system.host.name" => self.adapter.host_name().map(S2Response::NamespaceRead),
            _ => Err(missing(path)),
        }
    }
}
