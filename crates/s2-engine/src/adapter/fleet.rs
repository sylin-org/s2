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
        S2Error::Adapter(msg) => {
            let low = msg.to_ascii_lowercase();
            if low.contains("unsupported_version") || low.contains("http 426") {
                FleetFailureKind::UnsupportedVersion
            } else if low.contains("policy_denied")
                || low.contains("http 403")
                || low.contains("read-only")
                || low.contains("read_only")
            {
                FleetFailureKind::PolicyDenied
            } else if low.contains("timed out")
                || low.contains("timeout")
                || low.contains("http 408")
                || low.contains("http 504")
            {
                FleetFailureKind::Timeout
            } else if low.contains("capability_unavailable") || low.contains("http 501") {
                FleetFailureKind::CapabilityUnavailable
            } else if low.contains("connection refused")
                || low.contains("failed to connect")
                || low.contains("failed to resolve")
                || low.contains("unreachable")
            {
                FleetFailureKind::Unreachable
            } else if low.contains("invalid json") {
                FleetFailureKind::InvalidResponse
            } else {
                FleetFailureKind::TransportError
            }
        }
    }
}

/// Fleet discovery & Gear-2 remote execution seam (mDNS `lan cards` + HTTP `lan/<target>` fan-out).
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

    /// Current locally attested identity. Never infer this from a peer's address.
    fn local_fleet_id(&self) -> Option<String> {
        None
    }

    /// Gear-2 targeted remote execution of an S² command against a discovered peer.
    fn remote_exec(&self, peer: &MachineCard, cmd: &str) -> Result<S2Response, S2Error>;

    /// Returns `true` when this provider supports versioned structured [`VersionedWireQuery`]
    /// execution via [`FleetProvider::remote_wire_query`].
    fn supports_wire_query(&self) -> bool {
        false
    }

    /// Gear-2 targeted remote execution of a versioned structured [`VersionedWireQuery`]
    /// against a discovered peer, returning explicit [`FleetFailureKind`] classifications on error.
    fn remote_wire_query(
        &self,
        peer: &MachineCard,
        _req: &VersionedWireQuery,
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
