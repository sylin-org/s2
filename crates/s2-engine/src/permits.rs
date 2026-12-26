//! Column grants for a single caller. The source policy is checked before acquisition.
use linqr::entity::Queryable;
use linqr::guard::{AccessDecision, ColumnUsage, Guard, GuardContributor, Permit, Veil};
use linqr::ir::ColumnDef;
use linqr::prelude::Rule;
use s2_spec::{CanonicalDomain, CapabilityPolicy, TrustRing};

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
    domain: CanonicalDomain,
    caller_ring: TrustRing,
    policy: &CapabilityPolicy,
) -> Permit<'static, T> {
    let source = format!("system.telemetry.{}", domain.name());
    let caller_ring = if domain != CanonicalDomain::Capabilities
        && !policy
            .effective_ceiling(&source, s2_spec::PolicyVerb::Read, false)
            .allows(caller_ring)
    {
        TrustRing::Off
    } else {
        caller_ring
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureAdapter, S2Engine, S2Response, WatchSpec};
    use futures_util::StreamExt;
    use linqr_wire::WireQuery;
    use s2_spec::PolicyPosture;
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn engine() -> S2Engine {
        let engine = S2Engine::new(Arc::new(FixtureAdapter));
        engine.set_policy(CapabilityPolicy::for_posture(PolicyPosture::OpenLanRead));
        engine
    }

    fn rows(engine: &S2Engine, domain: CanonicalDomain) -> Vec<Value> {
        let S2Response::QueryResult { rows, .. } = engine
            .execute_wire_query(domain, WireQuery::default(), None)
            .unwrap()
        else {
            panic!("expected rows")
        };
        rows
    }

    #[test]
    fn lan_ring_veils_sensitive_process_and_service_fields() {
        let local = engine();
        let lan = local.for_caller(TrustRing::Lan, true);
        for (domain, field) in [
            (CanonicalDomain::Processes, "exe_path"),
            (CanonicalDomain::Services, "account"),
            (CanonicalDomain::Services, "binary_path"),
        ] {
            let full = rows(&local, domain);
            let limited = rows(&lan, domain);
            assert_eq!(full.len(), limited.len());
            assert!(
                full.iter().any(|r| r
                    .get(field)
                    .is_some_and(|v| v.is_string() && v != "[redacted]")),
                "{field} {full:?}"
            );
            for (a, b) in full.iter().zip(limited) {
                assert_eq!(a["id"], b["id"]);
                assert!(b[field].is_null() || b[field] == "[redacted]", "{b:?}");
            }
        }
    }

    #[test]
    fn lan_ring_cannot_probe_denied_column_via_where() {
        let lan = engine().for_caller(TrustRing::Lan, true);
        for raw in [
            json!({"filter":{"field":"exe_path","op":"eq","value":"probe"}}),
            json!({"order_by":[{"field":"exe_path","dir":"asc"}]}),
        ] {
            let q = WireQuery::try_from(raw).unwrap();
            assert!(
                lan.execute_wire_query(CanonicalDomain::Processes, q, None)
                    .is_err()
            );
        }
    }

    #[test]
    fn mesh_keeps_operational_telemetry_but_hides_identity() {
        let mesh = engine().for_caller(TrustRing::Mesh, true);
        let services = rows(&mesh, CanonicalDomain::Services);
        assert!(services.iter().any(|row| row["status"].is_string()));
        assert!(
            services
                .iter()
                .all(|r| r["account"].is_null() || r["account"] == "[redacted]")
        );
        assert!(mesh.execute_str("services where account = probe").is_err());
        assert!(mesh.execute_str("services select id,status").is_ok());
    }

    #[test]
    fn off_ring_denies_query() {
        let off = engine().for_caller(TrustRing::Off, false);
        assert!(off.execute_str("services count").is_err());
        use linqr::prelude::LinqSource;
        use linqr_wire::{Questions, WireResponse};
        let permit = permit_for_ring::<s2_spec::ServiceRecord>(
            CanonicalDomain::Services,
            TrustRing::Off,
            &off.policy(),
        );
        let count = crate::parse_domain_query_str(CanonicalDomain::Services, "count")
            .unwrap()
            .wire_query;
        if let Ok(plan) = permit.answers(crate::DEFAULT_WIRE_LIMITS).compile(&count) {
            let services = off.adapter().services(None).unwrap();
            assert!(matches!(services.ask(&plan), Ok(WireResponse::Count(0))));
        }
    }

    #[tokio::test]
    async fn lan_watch_cannot_probe_or_return_a_service_account() {
        let engine = Arc::new(engine());
        let mut spec = WatchSpec::new(CanonicalDomain::Services);
        spec.take = Some(1);
        let ev = engine
            .watch_for_caller(spec.clone(), TrustRing::Lan, true)
            .next()
            .await
            .unwrap()
            .unwrap();
        assert!(ev.row["account"].is_null() || ev.row["account"] == "[redacted]");
        spec.wire_query =
            WireQuery::try_from(json!({"filter":{"field":"account","op":"eq","value":"probe"}}))
                .unwrap();
        assert!(
            engine
                .watch_for_caller(spec, TrustRing::Lan, true)
                .next()
                .await
                .unwrap()
                .is_err()
        );
    }
}
