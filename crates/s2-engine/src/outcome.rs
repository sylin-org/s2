//! Derive automation and presentation from native evidence, never diagnostic text.
use super::*;
use serde::Serializer;

fn fleet(
    results: &[FleetHostResponse],
    failures: &[FleetHostFailure],
    skipped: &[String],
) -> Disposition {
    let successful = results
        .iter()
        .filter(|reply| !reply.response.action_failed())
        .count();
    if successful != results.len() || !failures.is_empty() {
        if successful == 0
            && !results
                .iter()
                .any(|r| r.response.disposition() == Disposition::Partial)
        {
            Disposition::Failed
        } else {
            Disposition::Partial
        }
    } else if successful > 0 {
        Disposition::Complete
    } else if skipped.is_empty() {
        Disposition::Unknown
    } else {
        Disposition::Skipped
    }
}
impl S2Response {
    pub fn disposition(&self) -> Disposition {
        match self {
            Self::Mutation(r) => Disposition::service(r),
            Self::NamespaceReceipt(r) => Disposition::namespace(r),
            Self::SelectionActionReceipt(r) => crate::select_exec::disposition(r),
            Self::ClauseFailure { .. } => Disposition::Failed,
            Self::Batch { results, .. } if results.iter().any(Self::action_failed) => {
                if results.iter().any(|r| !r.action_failed()) {
                    Disposition::Partial
                } else {
                    Disposition::Failed
                }
            }
            Self::FleetResult {
                results,
                failures,
                skipped_hosts,
                ..
            } => fleet(results, failures, skipped_hosts),
            _ => Disposition::Complete,
        }
    }
    pub fn action_failed(&self) -> bool {
        self.disposition().failed()
    }
}

// An additive presentation field on the response envelope. A peer's supplied
// disposition is ignored on input and recomputed from its typed receipt.
#[derive(Serialize)]
struct Presented<'a, T> {
    #[serde(flatten)]
    receipt: &'a T,
    disposition: Disposition,
}

pub(super) fn service_wire<S: Serializer>(
    receipt: &MutationReceipt,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    Presented {
        receipt,
        disposition: Disposition::service(receipt),
    }
    .serialize(serializer)
}
pub(super) fn namespace_wire<S: Serializer>(
    receipt: &NamespaceReceipt,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    Presented {
        receipt,
        disposition: Disposition::namespace(receipt),
    }
    .serialize(serializer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_evidence_survives_roundtrip_and_forged_labels() {
        let engine = S2Engine::isolated(Arc::new(FixtureAdapter));
        let S2Response::NamespaceReceipt(mut r) = engine.execute_str("session plan lock").unwrap()
        else {
            panic!()
        };
        for (name, dry, expected, failed) in [
            ("planned_dry_run", true, "preview", false),
            ("planned_dry_run", false, "unknown", true),
            ("started", false, "accepted", false),
            ("applied_pending_reboot", false, "pending_reboot", false),
            ("applied", true, "unknown", true),
            ("verified", false, "complete", false),
            ("future", false, "unknown", true),
            ("already_running", false, "failed", true),
        ] {
            r.outcome = name.into();
            r.dry_run = dry;
            r.message = if failed {
                "Success".into()
            } else {
                "timeout".into()
            };
            let reply = S2Response::NamespaceReceipt(r.clone());
            let mut wire = serde_json::to_value(&reply).unwrap();
            assert_eq!(wire["disposition"], expected);
            wire["disposition"] = "complete".into();
            let decoded: S2Response = serde_json::from_value(wire).unwrap();
            assert_eq!(decoded, reply);
            assert_eq!(decoded.action_failed(), failed);
        }
    }

    #[test]
    fn partial_failed_skipped_and_empty_are_distinct() {
        let ok = [FleetHostResponse {
            local_read: false,
            host: "first".into(),
            response: S2Response::ScalarCount {
                domain: "sample".into(),
                count: 0,
            },
        }];
        let failed = [FleetHostFailure {
            host: "other".into(),
            kind: FleetFailureKind::Timeout,
            error: "ok".into(),
        }];
        assert_eq!(fleet(&ok, &failed, &[]), Disposition::Partial);
        assert_eq!(fleet(&[], &failed, &[]), Disposition::Failed);
        assert_eq!(fleet(&[], &[], &["other".into()]), Disposition::Skipped);
        assert_eq!(fleet(&[], &[], &[]), Disposition::Unknown);
    }

    #[test]
    fn provider_kinds_are_independent_of_diagnostic_language() {
        for message in [
            "HTTP 403 timeout",
            "connexion refusee",
            "device busy",
            "successful",
        ] {
            let err = S2Error::Peer {
                kind: FleetFailureKind::InvalidResponse,
                message: message.into(),
            };
            assert_eq!(
                classify_s2_error_for_fleet(&err),
                FleetFailureKind::InvalidResponse
            );
            assert_eq!(
                classify_s2_error_for_fleet(&S2Error::Adapter(message.into())),
                FleetFailureKind::TransportError
            );
            #[cfg(feature = "media")]
            {
                assert!(is_recoverable_audio_error(&S2Error::AudioInterrupted(
                    message.into()
                )));
                assert!(!is_recoverable_audio_error(&S2Error::Adapter(
                    message.into()
                )));
            }
        }
    }
}
