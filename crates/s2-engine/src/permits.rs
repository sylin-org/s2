pub use s2_spec::permits::permit_for_ring;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureAdapter, S2Engine, S2Response, WatchSpec};
    use futures_util::StreamExt;
    use linqr_wire::WireQuery;
    use s2_spec::PolicyPosture;
    use s2_spec::{CapabilityPolicy, ResourcePath, TrustRing};
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn engine() -> S2Engine {
        let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
        engine.set_policy(CapabilityPolicy::for_posture(PolicyPosture::OpenLanRead));
        engine
    }

    fn rows(engine: &S2Engine, domain: ResourcePath) -> Vec<Value> {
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
            (ResourcePath::PROCESS_INVENTORY, "exe_path"),
            (ResourcePath::SERVICE_INVENTORY, "account"),
            (ResourcePath::SERVICE_INVENTORY, "binary_path"),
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
                lan.execute_wire_query(ResourcePath::PROCESS_INVENTORY, q, None)
                    .is_err()
            );
        }
    }

    #[test]
    fn mesh_keeps_operational_telemetry_but_hides_identity() {
        let mesh = engine().for_caller(TrustRing::Mesh, true);
        let services = rows(&mesh, ResourcePath::SERVICE_INVENTORY);
        assert!(services.iter().any(|row| row["status"].is_string()));
        assert!(
            services
                .iter()
                .all(|r| r["account"].is_null() || r["account"] == "[redacted]")
        );
        assert!(
            mesh.execute_str("system.service.inventory where account = probe")
                .is_err()
        );
        assert!(
            mesh.execute_str("system.service.inventory select id,status")
                .is_ok()
        );
    }

    #[test]
    fn off_ring_denies_query() {
        let off = engine().for_caller(TrustRing::Off, false);
        assert!(off.execute_str("system.service.inventory count").is_err());
        use linqr::prelude::LinqSource;
        use linqr_wire::{Questions, WireResponse};
        let permit = permit_for_ring::<s2_spec::ServiceRecord>(
            ResourcePath::SERVICE_INVENTORY,
            TrustRing::Off,
            &off.policy(),
        );
        let count = crate::parse_domain_query_str(ResourcePath::SERVICE_INVENTORY, "count")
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
        let mut spec = WatchSpec::new(ResourcePath::SERVICE_INVENTORY);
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
