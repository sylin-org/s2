//! Per-engine observation state. A wake carries no value or authority. A
//! single lock serializes acquisition; revisions arriving during a slow read
//! remain pending for the next consumer. No background polling on cache hits.
use crate::{
    S2Engine, S2Error,
    adapter::{MachineProfile, collect_host_audit},
};
use s2_spec::{CardMode, MachineCard, NamespaceValue};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MachineChange {
    Hostname,
    Inventory,
    Policy,
}

/// Coalesced dirty generations, not a stream of past transitions.
#[derive(Default, Clone, Copy)]
pub struct MachineRevision {
    hostname: u64,
    inventory: u64,
}

struct Sample {
    profile: MachineProfile,
    observed: Instant,
    revision: MachineRevision,
}

#[derive(Default)]
pub(crate) struct MachineModel {
    sample: Mutex<Option<Sample>>,
    revision: watch::Sender<MachineRevision>,
}

impl S2Engine {
    pub fn machine_revision(&self) -> watch::Receiver<MachineRevision> {
        self.machine.revision.subscribe()
    }

    /// Callers can ask for a reread, never supply a replacement observation.
    pub fn invalidate_machine(&self, change: MachineChange) {
        self.machine.revision.send_modify(|r| match change {
            MachineChange::Hostname => r.hostname = r.hostname.wrapping_add(1),
            MachineChange::Inventory => r.inventory = r.inventory.wrapping_add(1),
            // Policy is projected at read time, without reacquiring hardware.
            MachineChange::Policy => {}
        });
    }

    /// Listener details and policy are projections, never shared grants.
    /// A caller may demand fresher evidence but cannot extend its lifetime.
    pub fn machine_card(
        &self,
        mode: CardMode,
        port: u64,
        max_age: Duration,
    ) -> Result<MachineCard, S2Error> {
        let mut slot = self
            .machine
            .sample
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = *self.machine.revision.borrow();
        let adapter = self.adapter.as_ref();
        if slot.as_ref().is_none_or(|s| {
            s.revision.inventory != current.inventory
                || s.observed.elapsed() >= max_age.min(Duration::from_secs(60))
        }) {
            let observed = Instant::now();
            let bundle = collect_host_audit(adapter)?;
            *slot = Some(Sample {
                observed,
                profile: MachineProfile::observe(adapter, &bundle),
                revision: current,
            });
        }
        let s = slot.as_mut().expect("successful observation");
        if s.revision.hostname != current.hostname {
            let NamespaceValue::String { value } = adapter.host_name()?.value else {
                return Err(S2Error::Adapter("expected a hostname observation".into()));
            };
            if value.trim().is_empty() {
                return Err(S2Error::Adapter("empty hostname observation".into()));
            }
            s.profile.set_hostname(value);
            s.revision.hostname = current.hostname;
        }
        Ok(s.profile.project(mode, port, &self.policy()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureAdapter, S2Response};
    use s2_spec::{CardTrust, TrustRing};
    use std::sync::Arc;

    fn sample_time(engine: &S2Engine) -> Instant {
        engine
            .machine
            .sample
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .observed
    }

    #[test]
    fn committed_rename_wakes_clones_and_rechecks_only_the_observed_name() {
        let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
        let mut events = engine.machine_revision();
        let read = || {
            engine
                .machine_card(CardMode::Local, 0, Duration::from_secs(60))
                .unwrap()
        };
        let expected = read();
        let observed = sample_time(&engine);
        engine.execute_str("plan set hostname new-name").unwrap();
        engine.execute_str("set hostname node-zero").unwrap();
        assert!(
            engine
                .for_caller(TrustRing::Mesh, false)
                .execute_str("set hostname new-name")
                .is_err()
        );
        assert!(!events.has_changed().unwrap());
        engine
            .machine
            .sample
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .profile
            .set_hostname("stale-name".into());
        assert_eq!(read().id, "stale-name");
        let S2Response::NamespaceReceipt(receipt) =
            engine.clone().execute_str("set hostname new-name").unwrap()
        else {
            panic!()
        };
        assert_eq!(receipt.outcome, "applied");
        assert!(events.has_changed().unwrap());
        events.borrow_and_update();
        // The stateless fixture still reports node-zero. A hint or receipt
        // cannot supply an invented replacement value.
        assert_eq!(read(), expected);
        assert_eq!(sample_time(&engine), observed);
        assert!(!events.has_changed().unwrap());
    }

    #[test]
    fn projections_are_independent_and_invalidations_do_not_extend_health() {
        let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
        let read = || {
            engine
                .machine_card(CardMode::Local, 0, Duration::from_secs(60))
                .unwrap()
        };
        let first = read();
        let observed = sample_time(&engine);
        let mut advertised = engine
            .clone()
            .machine_card(CardMode::Ro, 7722, Duration::from_secs(60))
            .unwrap();
        advertised.trust = CardTrust::Verified;
        advertised.https_url = "https://other.invalid".into();
        assert_eq!(advertised.port, 7722);
        assert_eq!(advertised.mode, CardMode::Ro);
        assert_eq!(read(), first);
        let mut events = engine.machine_revision();
        engine.invalidate_machine(MachineChange::Hostname);
        engine.set_policy(engine.policy());
        assert!(events.has_changed().unwrap());
        events.borrow_and_update();
        assert_eq!(read(), first);
        assert_eq!(sample_time(&engine), observed);
        engine.invalidate_machine(MachineChange::Inventory);
        engine.invalidate_machine(MachineChange::Hostname);
        assert_eq!(read(), first);
        assert!(sample_time(&engine) > observed);
        engine
            .machine
            .sample
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .observed -= Duration::from_secs(61);
        engine.invalidate_machine(MachineChange::Hostname);
        assert_eq!(read(), first);
        assert!(sample_time(&engine) > observed);
    }
}
