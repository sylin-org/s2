//! Column grants for a single caller. The source policy is checked before acquisition.
use linqr::entity::Queryable;
use linqr::guard::{AccessDecision, ColumnUsage, Guard, GuardContributor, Permit, Veil};
use linqr::ir::ColumnDef;
use linqr::prelude::Rule;
use crate::{ResourcePath, CapabilityPolicy, TrustRing};

struct RingGuard(TrustRing);

impl RingGuard {
    fn sensitive(&self, col: &ColumnDef) -> bool {
        col.path.iter().any(|field| match *field {
            "policy_path" | "exe_path" | "binary_path" | "account" | "native_instance_id"
            | "command_line" | "cmdline" | "user_name" | "username" | "serial_number"
            | "socket_path" | "local_path" | "remote_path" => self.0 != TrustRing::Local,
            "local_addr" | "remote_addr" | "local_address" | "remote_address" | "local_ip"
            | "remote_ip" | "path" | "mount" | "mount_point" | "export_target" => {
                self.0 == TrustRing::Lan
            }
            _ => false,
        })
    }
}

impl GuardContributor<()> for RingGuard {
    fn check_column(&self, col: &ColumnDef, usage: ColumnUsage, _: &()) -> AccessDecision {
        if self.0 == TrustRing::Off || (self.sensitive(col) && usage != ColumnUsage::Project) {
            AccessDecision::Deny("Field unavailable for this operation".into())
        } else {
            AccessDecision::Abstain
        }
    }
    fn veil(&self, col: &ColumnDef, _: &()) -> Option<Veil<()>> {
        if self.sensitive(col) {
            Some(|_, _| "[redacted]".into())
        } else {
            None
        }
    }
}

pub fn permit_for_ring<T: Queryable>(
    domain: ResourcePath,
    caller_ring: TrustRing,
    policy: &CapabilityPolicy,
) -> Permit<'static, T> {
    let source = domain.name();
    let caller_ring = if !policy
            .effective_ceiling(source, crate::PolicyVerb::Read, false)
            .allows(caller_ring)
    {
        TrustRing::Off
    } else {
        caller_ring
    };
    permit_for_authorized_source(caller_ring)
}

/// Apply column veils after the caller's source grant was checked.
pub fn permit_for_authorized_source<T: Queryable>(caller_ring:TrustRing)->Permit<'static,T>{
    let rule = if caller_ring == TrustRing::Off {
        !Rule::<T>::empty()
    } else {
        Rule::<T>::empty()
    };
    Permit::new(
        rule,
        Guard::allow_unclassified().with(RingGuard(caller_ring)),
        (),
    )
}
