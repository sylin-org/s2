use crate::fanout::ExecRequest;
use crate::{KoiBridge, MdnsFleetProvider, member};
use s2_engine::{S2Error, S2Response};
use s2_spec::{FleetFailureKind, MachineCard, ResourceWireQuery};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Injectable verified HTTPS transport for executing S² remote commands and structured queries
/// over Koi's authenticated MeshHttps routes.
pub trait VerifiedHttpsTransport: Send + Sync + 'static {
    fn post_exec_verified(
        &self,
        https_url: &str,
        cmd: &str,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<S2Response, S2Error>;

    /// Executes a versioned structured [`ResourceWireQuery`] over verified HTTPS (`POST /api/v1/s2`),
    /// returning explicit [`FleetFailureKind`] classifications on error.
    fn post_wire_query_verified(
        &self,
        https_url: &str,
        _req: &ResourceWireQuery,
        _connect_timeout: Duration,
        _read_timeout: Duration,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        Err((
            FleetFailureKind::TransportError,
            format!(
                "verified HTTPS transport for `{https_url}` does not support structured wire_query execution"
            ),
        ))
    }
}

pub struct KoiVerifiedTransport {
    koi: KoiBridge,
}

impl fmt::Debug for KoiVerifiedTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KoiVerifiedTransport")
            .field("koi", &self.koi)
            .finish_non_exhaustive()
    }
}

impl KoiVerifiedTransport {
    pub fn new(koi: KoiBridge) -> Self {
        Self { koi }
    }
}

impl VerifiedHttpsTransport for KoiVerifiedTransport {
    fn post_exec_verified(
        &self,
        https_url: &str,
        cmd: &str,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<S2Response, S2Error> {
        let payload = serde_json::to_vec(&ExecRequest { cmd }).map_err(|e| {
            S2Error::Adapter(format!(
                "failed to serialize verified exec request JSON: {e}"
            ))
        })?;
        member::post(
            &self.koi,
            https_url,
            &payload,
            connect_timeout,
            read_timeout,
        )
        .map_err(|(_, msg)| S2Error::Adapter(msg))
    }

    fn post_wire_query_verified(
        &self,
        https_url: &str,
        req: &ResourceWireQuery,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        let payload = serde_json::to_vec(req).map_err(|e| {
            (
                FleetFailureKind::QueryError,
                format!("failed to serialize verified wire_query request JSON: {e}"),
            )
        })?;
        member::post(
            &self.koi,
            https_url,
            &payload,
            connect_timeout,
            read_timeout,
        )
    }
}

fn normalize_https_base_url(raw: &str) -> Result<String, S2Error> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.len() <= 8
        || !trimmed
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        return Err(S2Error::Adapter(format!(
            "verified Koi HTTPS route `{raw}` must start with `https://`"
        )));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(S2Error::Adapter(format!(
            "verified Koi HTTPS route `{raw}` contains invalid whitespace or control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

#[derive(Clone)]
pub(crate) enum TransportSlot {
    DefaultFromKoi(Option<Arc<dyn VerifiedHttpsTransport>>),
    Custom(Option<Arc<dyn VerifiedHttpsTransport>>),
}

impl TransportSlot {
    pub(crate) fn from_koi(koi: &KoiBridge) -> Self {
        if koi.is_enabled() {
            Self::DefaultFromKoi(Some(Arc::new(KoiVerifiedTransport::new(koi.clone()))))
        } else {
            Self::DefaultFromKoi(None)
        }
    }

    pub(crate) fn as_transport(&self) -> Option<&Arc<dyn VerifiedHttpsTransport>> {
        match self {
            Self::DefaultFromKoi(t) | Self::Custom(t) => t.as_ref(),
        }
    }

    pub(crate) const fn is_custom(&self) -> bool {
        matches!(self, Self::Custom(_))
    }
}

impl MdnsFleetProvider {
    fn resolve_verified_https_route(&self, peer: &MachineCard) -> Result<String, S2Error> {
        let key = peer.id.trim().to_ascii_lowercase();

        if self.koi.is_enabled() {
            match self.koi.fetch_space_context() {
                Some(ctx) => {
                    if ctx.roster_stale || ctx.expired_or_revoked_set.contains(&key) {
                        return Err(S2Error::Adapter(format!(
                            "verified Koi HTTPS transport unavailable for `{}`: Koi trust or route has expired or been revoked (no downgrade to ambient HTTP)",
                            peer.id
                        )));
                    }
                    if !ctx.verified_set.contains(&key) {
                        return Err(S2Error::Adapter(format!(
                            "verified Koi HTTPS transport unavailable for `{}`: peer is no longer verified in Koi certmesh (no downgrade to ambient HTTP)",
                            peer.id
                        )));
                    }
                    let Some(live_url) = ctx.mesh_s2_urls.get(&key) else {
                        let snapshot = match ctx.remote_route_count {
                            None => "could not read Koi HTTPS route snapshot",
                            Some(0) => "Koi reports zero remote S² routes",
                            Some(_) => "no matching S² route in Koi's current remote routes",
                        };
                        let discovery = if peer.https_url.trim().is_empty() {
                            "no route at discovery"
                        } else {
                            "route present at discovery"
                        };
                        return Err(S2Error::Adapter(format!(
                            "verified Koi HTTPS transport unavailable for `{}`: {snapshot} ({discovery}, no downgrade to ambient HTTP)",
                            peer.id
                        )));
                    };
                    return normalize_https_base_url(live_url).map_err(|e| {
                        S2Error::Adapter(format!(
                            "verified Koi HTTPS transport unavailable for `{}`: {e} (no downgrade to ambient HTTP)",
                            peer.id
                        ))
                    });
                }
                None if !self.transport.is_custom() => {
                    return Err(S2Error::Adapter(format!(
                        "verified Koi HTTPS transport unavailable for `{}`: local Koi daemon is unreachable (no downgrade to ambient HTTP)",
                        peer.id
                    )));
                }
                None => {}
            }
        }

        let candidate = peer.https_url.trim();
        if candidate.is_empty() {
            return Err(S2Error::Adapter(format!(
                "verified Koi HTTPS transport unavailable for `{}`: missing `https://` route (no downgrade to ambient HTTP)",
                peer.id
            )));
        }
        normalize_https_base_url(candidate).map_err(|e| {
            S2Error::Adapter(format!(
                "verified Koi HTTPS transport unavailable for `{}`: {e} (no downgrade to ambient HTTP)",
                peer.id
            ))
        })
    }

    pub(crate) fn exec_verified(
        &self,
        peer: &MachineCard,
        cmd: &str,
        mutating: bool,
    ) -> Result<S2Response, S2Error> {
        let https_url = self.resolve_verified_https_route(peer).map_err(|err| {
            if mutating {
                S2Error::Adapter(format!(
                    "refusing remote mutation on `{}`: requires verified Koi HTTPS identity and route ({err})",
                    peer.id
                ))
            } else {
                err
            }
        })?;

        let Some(transport) = self.transport.as_transport() else {
            return if mutating {
                Err(S2Error::Adapter(format!(
                    "refusing remote mutation on `{}`: requires verified Koi HTTPS identity and route (no downgrade to ambient HTTP)",
                    peer.id
                )))
            } else {
                Err(S2Error::Adapter(format!(
                    "verified Koi HTTPS transport unavailable for `{}`: no verified HTTPS transport configured (no downgrade to ambient HTTP)",
                    peer.id
                )))
            };
        };

        transport
            .post_exec_verified(
                &https_url,
                cmd,
                self.exec_connect_timeout,
                self.exec_read_timeout,
            )
            .map_err(|err| {
                let msg = err.to_string();
                if msg.contains("verified Koi HTTPS") {
                    err
                } else {
                    S2Error::Adapter(format!(
                        "verified Koi HTTPS transport unavailable for `{}`: {msg}",
                        peer.id
                    ))
                }
            })
    }

    pub(crate) fn wire_query_verified(
        &self,
        peer: &MachineCard,
        req: &ResourceWireQuery,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        let https_url = self
            .resolve_verified_https_route(peer)
            .map_err(|err| (FleetFailureKind::TransportError, err.to_string()))?;

        let Some(transport) = self.transport.as_transport() else {
            return Err((
                FleetFailureKind::TransportError,
                format!(
                    "verified Koi HTTPS transport unavailable for `{}`: no verified HTTPS transport configured (no downgrade to ambient HTTP)",
                    peer.id
                ),
            ));
        };

        transport
            .post_wire_query_verified(
                &https_url,
                req,
                self.exec_connect_timeout,
                self.exec_read_timeout,
            )
            .map_err(|(kind, msg)| {
                if msg.contains("verified Koi HTTPS") {
                    (kind, msg)
                } else {
                    (
                        kind,
                        format!(
                            "verified Koi HTTPS transport unavailable for `{}`: {msg}",
                            peer.id
                        ),
                    )
                }
            })
    }
}
