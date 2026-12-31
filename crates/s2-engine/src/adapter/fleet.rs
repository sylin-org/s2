use super::*;

/// Classifies an [`S2Error`] into a structured [`FleetFailureKind`] for fleet outcomes.
pub fn classify_s2_error_for_fleet(err: &S2Error) -> FleetFailureKind {
    match err {
        S2Error::PolicyDenied(_) => FleetFailureKind::PolicyDenied,
        S2Error::CapabilityUnavailable { .. } => FleetFailureKind::CapabilityUnavailable,
        S2Error::Parse { .. }
        | S2Error::Query { .. }
        | S2Error::UnknownDomain { .. }
        | S2Error::NotFound { .. } => FleetFailureKind::QueryError,
        S2Error::Peer { kind, .. } => *kind,
        S2Error::Adapter(_) | S2Error::AudioInterrupted(_) => FleetFailureKind::TransportError,
    }
}

/// A one-shot transport capability bound by the provider to a verified
/// participant. No observation, address or key supplied by the peer can
/// redirect it. The connection still authenticates at dispatch.
pub type MemberCall = Box<
    dyn FnOnce(
            &str,
            Option<&ResourceWireQuery>,
        ) -> futures_util::future::BoxFuture<
            'static,
            Result<S2Response, (FleetFailureKind, String)>,
        > + Send,
>;

#[derive(Default)]
pub struct FleetRoster {
    pub cards: Vec<MachineCard>,
    pub members: std::collections::BTreeMap<String, MemberCall>,
    pub failures: Vec<crate::FleetHostFailure>,
    pub local_id: Option<String>,
}

/// Fleet discovery & Gear-2 remote execution seam (mDNS `lan cards` + HTTP `fleet/<target>` fan-out).
pub trait FleetProvider: Send + Sync + 'static {
    /// Gear-1 zero-TCP discovery of peer [`MachineCard`]s (e.g. via mDNS TXT records).
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error>;

    /// Include configured targets that failed before returning a card. A
    /// discovery failure is a per-host outcome, never a fabricated card.
    fn discover_for_query(
        &self,
        _target: &str,
    ) -> Result<(Vec<MachineCard>, Vec<crate::FleetHostFailure>), S2Error> {
        self.discover_cards().map(|cards| (cards, Vec::new()))
    }

    /// Ordinary commands need a route. A full observation is optional.
    fn roster(&self, target: &str, _require_cards: bool) -> Result<FleetRoster, S2Error> {
        let (cards, failures) = self.discover_for_query(target)?;
        Ok(FleetRoster {
            cards,
            failures,
            local_id: self.local_fleet_id(),
            ..Default::default()
        })
    }

    /// Best-effort local wake following a committed OS mutation.
    fn invalidate_local(&self, _change: crate::MachineChange) {}

    /// Current locally attested identity. Never infer this from a peer's address.
    fn local_fleet_id(&self) -> Option<String> {
        None
    }

    /// Gear-2 targeted remote execution of an S² command against a discovered peer.
    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error>;

    /// Returns `true` when this provider supports versioned structured [`ResourceWireQuery`]
    /// execution via [`FleetProvider::remote_wire_query`].
    fn supports_wire_query(&self) -> bool {
        false
    }

    /// Gear-2 targeted remote execution of a versioned structured [`ResourceWireQuery`]
    /// against a discovered peer, returning explicit [`FleetFailureKind`] classifications on error.
    fn remote_wire_query(
        &self,
        peer: &MachineCard,
        _req: &ResourceWireQuery,
    ) -> Result<S2Response, (FleetFailureKind, String)> {
        Err((
            FleetFailureKind::TransportError,
            format!(
                "fleet provider for peer `{}` does not support structured wire_query execution",
                peer.id
            ),
        ))
    }

    /// Optional opportunistic Koi horizontal space summary (certmesh roster, local routes, HTTPS URL).
    fn koi_space_summary(&self) -> Option<KoiSpaceSummary> {
        None
    }

    /// Optional Koi horizontal route/service trace payload for `s2 explain <target>`.
    fn koi_explain(&self, _target: &str) -> Option<serde_json::Value> {
        None
    }

    /// Optional last known telemetry observation timestamp (Unix ms) for a discovered peer.
    /// Used when a live workload evidence refresh fails or times out so stale age is preserved honestly.
    fn peer_last_observed_ms(&self, _peer: &MachineCard) -> Option<u64> {
        None
    }
}

/// Default no-op fleet provider used when LAN discovery is disabled or unconfigured.
pub struct NoopFleetProvider;

impl FleetProvider for NoopFleetProvider {
    fn discover_cards(&self) -> Result<Vec<MachineCard>, S2Error> {
        Ok(Vec::new())
    }

    fn remote_exec(&self, peer: &MachineCard, _cmd: &str) -> Result<S2Response, S2Error> {
        Err(S2Error::Adapter(format!(
            "fleet provider is not configured to reach peer `{}` ({}:{})",
            peer.id, peer.address, peer.port
        )))
    }
}
