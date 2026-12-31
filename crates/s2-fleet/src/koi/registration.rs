use super::*;
use std::time::Instant;

/// Opportunistic lifecycle registrar for `s2 serve` against a local Koi daemon.
///
/// Koi projects HTTPS routes from the leased web and MCP offers. The proxy
/// binds an ephemeral port, so it must never create a durable operator mapping.
pub struct KoiRegistrar {
    bridge: KoiBridge,
    host: String,
    port: u16,
    operator_port: u16,
    space_name: String,
    s2_https_url: Option<String>,
    renewed: Option<(Instant, bool)>,
    pub(super) published_instance: Option<String>,
    shut_down: AtomicBool,
}

impl KoiRegistrar {
    /// Opportunistically registers S² with a local Koi daemon.
    ///
    /// Uses [`KoiBridge::from_env`] when `koi_url` is `None`. Returns `None` silently if Koi
    /// is disabled or unreachable.
    pub fn register(
        koi_url: Option<&str>,
        card: &MachineCard,
        operator_port: u16,
        port: u16,
    ) -> Option<Self> {
        let bridge = match koi_url {
            Some(url) => KoiBridge::new(Some(url.to_owned())),
            None => KoiBridge::from_env(),
        };
        let mut registrar = Self::pending(bridge, operator_port, port)?;
        registrar.refresh(card, None).ok()?;
        Some(registrar)
    }

    /// Keep the LAN-classified listener alive even when Koi starts after S².
    /// No requests or cleanup are issued until registration is attempted.
    pub fn pending(bridge: KoiBridge, operator_port: u16, port: u16) -> Option<Self> {
        if !bridge.is_enabled() || port == 0 || port == operator_port {
            return None;
        }
        Some(Self {
            bridge,
            host: String::new(),
            port,
            operator_port,
            space_name: String::new(),
            s2_https_url: None,
            renewed: None,
            published_instance: None,
            shut_down: AtomicBool::new(false),
        })
    }

    /// Reconcile both leased offers before refreshing readiness. Return true
    /// only when an offer replacement was acknowledged. The lifecycle event
    /// is a wakeup, never authority to publish to a different Koi instance.
    pub fn refresh(
        &mut self,
        card: &MachineCard,
        ready_instance: Option<&str>,
    ) -> Result<bool, S2Error> {
        let changed = self.reconcile(&card.id, ready_instance, true)?;
        if !self.shut_down.load(Ordering::Acquire) {
            self.report_health(card)?;
        }
        Ok(changed)
    }

    /// Invalidation only. Never refresh health from stale observations or
    /// extend the regular renewal deadline due to unrelated DNS activity.
    pub fn refresh_projection(&mut self) -> Result<bool, S2Error> {
        let changed = self.reconcile("", None, false)?;
        if changed {
            self.post_endpoint_readiness(true, "s2 endpoint ready")?;
        }
        Ok(changed)
    }

    /// A just-published mesh lease may precede its HTTPS route.
    pub fn awaiting_projection(&self) -> bool {
        self.renewed.is_some_and(|(_, mesh)| mesh) && self.s2_https_url.is_none()
    }

    fn reconcile(
        &mut self,
        card_id: &str,
        ready_instance: Option<&str>,
        health: bool,
    ) -> Result<bool, S2Error> {
        if self.shut_down.load(Ordering::Acquire) {
            return Ok(false);
        }
        let status = self
            .bridge
            .get_status()
            .ok_or_else(|| S2Error::Adapter("Koi status unavailable".into()))?;
        if ready_instance.is_some_and(|id| id.is_empty() || id != status.instance_id) {
            return Err(S2Error::Adapter(
                "Koi changed during lifecycle handshake".into(),
            ));
        }
        let port = self.port;
        let upstream = format!("127.0.0.1:{port}");
        let info = self
            .bridge
            .get_https_info()
            .ok_or_else(|| S2Error::Adapter("Koi HTTPS state unavailable".into()))?;
        // A rename does not require a daemon restart or a route change.
        // Projection-only wakes have no fresh card, so retain the last
        // acknowledged name when Koi has no machine label of its own.
        let host = koi_wire::sanitize_dns_label(
            [info.machine_name.as_str(), card_id, &self.host]
                .into_iter()
                .find(|s| !s.trim().is_empty())
                .unwrap_or("localhost"),
        );
        self.space_name = info.space_name.trim().to_owned();
        let route = info
            .routes
            .iter()
            .find(|r| r.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX));
        // Our own projection can still refer to the previous process until
        // its lease expires. Only the s2 offer owner may be superseded.
        if route.is_some_and(|r| r.source != "offer:s2" && r.upstream != upstream) {
            self.s2_https_url = None;
            return Err(S2Error::Adapter(
                "Koi s2 route belongs to another listener. Inspect koi routes before removing an obsolete mapping with koi unmap s2".into(),
            ));
        }
        let mesh = info.active && !route.is_some_and(|r| r.source != "offer:s2" && r.loopback_only);
        let url = route
            .filter(|r| mesh && !r.loopback_only && r.upstream == upstream)
            .map(|r| r.url.trim().to_owned())
            .filter(|s| s.starts_with("https://") && !s.contains(['<', '>']));
        // Without an instance ID, periodic owner replacement is the only
        // reliable way to recover a restart between two successful probes.
        let replace = ready_instance.is_some()
            || self.host != host
            || self
                .renewed
                .is_some_and(|(_, previous_mesh)| previous_mesh != mesh)
            || (health && status.instance_id.is_empty())
            || self.published_instance.as_deref() != Some(status.instance_id.as_str())
            || self.s2_https_url != url;
        // The normal 60 s health wake renews the 90 s lease. Koi renews
        // identical offers in place, without generating a store revision.
        let renew = health
            && self.renewed.is_none_or(|(t, _)| {
                t.elapsed() >= Duration::from_millis(KOI_READINESS_TTL_MS / 2)
            });
        if replace || renew {
            self.published_instance = None;
            self.publish(&host, url.as_deref(), mesh)?;
            // A projection-only PUT must not postpone the next scheduled
            // lease renewal (it might be just before the health tick).
            let renewed = match self.renewed {
                Some((last, _)) if !health => last,
                _ => Instant::now(),
            };
            self.renewed = Some((renewed, mesh));
            // A restart can race the PUT. Confirm the same instance accepted
            // the pair before reporting readiness.
            if !self
                .bridge
                .get_status()
                .is_some_and(|live| live.instance_id == status.instance_id)
            {
                return Err(S2Error::Adapter(
                    "Koi changed during offer replacement".into(),
                ));
            }
            self.host = host;
            self.s2_https_url = url;
            self.published_instance = Some(status.instance_id);
        }
        Ok(replace)
    }

    fn publish(&self, host: &str, url: Option<&str>, mesh: bool) -> Result<(), S2Error> {
        let port = self.port;
        let generation = format!("{host}:{}", self.operator_port);
        // On first publication Koi may not have materialized the route yet.
        // Never advertise a previous proxy URL or a loopback URL to peers.
        let (web_project, mcp_project) = match url {
            Some(url) => (url.to_owned(), format!("{}/mcp", url.trim_end_matches('/'))),
            None if mesh => (String::new(), String::new()),
            None => (
                format!("http://127.0.0.1:{port}"),
                format!("http://127.0.0.1:{port}/mcp"),
            ),
        };
        let exposure = if mesh {
            ExposurePolicy::MeshHttps
        } else {
            ExposurePolicy::LocalOnly
        };
        let offer = |stable_id: &str, service: &str, kind: &str, project| OfferSpec {
            stable_id: stable_id.into(),
            generation: generation.clone(),
            service_name: service.into(),
            kind: kind.into(),
            host: host.to_owned(),
            address: "127.0.0.1".into(),
            port,
            locality: Locality::Loopback,
            network_scope: "loopback".into(),
            scheme: "http".into(),
            project,
            exposure,
            lifetime: Lifetime::Lease,
            lease_ttl_ms: Some(KOI_READINESS_TTL_MS),
            readiness: ReadinessMode::Reported,
            origin: "app".into(),
        };
        self.replace(vec![
            offer("s2-web", "s2", "_http._tcp", web_project),
            offer("s2-mcp", "s2-mcp", "_mcp._tcp", mcp_project),
        ])
    }

    fn replace(&self, offers: Vec<OfferSpec>) -> Result<(), S2Error> {
        let req = ReplaceOffersRequest {
            owner: KOI_OFFER_OWNER.into(),
            offers,
        };
        self.bridge
            .call(|c| async move { c.replace_offers(&req).await })
            .map(|_| ())
            .map_err(api_error)
    }

    /// Returns the MeshHttps URL published for S² (e.g. `https://s2.<machine>.<suffix>`), if any.
    pub fn s2_https_url(&self) -> Option<&str> {
        self.s2_https_url.as_deref()
    }

    /// Returns the Koi space name reported by certmesh (may be empty if certmesh is inactive).
    pub fn space_name(&self) -> &str {
        &self.space_name
    }

    /// Report the shared HTTP listener’s readiness for both web and MCP.
    ///
    /// Posts `observer: "s2.endpoint", kind: "http"` evidence to `/v1/evidence/readiness`.
    pub fn update_endpoint_readiness(&self, ready: bool, detail: &str) {
        if self.shut_down.load(Ordering::Acquire) || self.published_instance.is_none() {
            return;
        }
        let _ = self.post_endpoint_readiness(ready, detail);
    }

    fn post_endpoint_readiness(&self, ready: bool, detail: &str) -> Result<(), S2Error> {
        self.report(self.endpoint_reports(ready, detail))
    }

    fn endpoint_reports(&self, ready: bool, detail: &str) -> Vec<ReadinessReport> {
        ["s2-web", "s2-mcp"]
            .into_iter()
            .map(|id| ReadinessReport {
                endpoint_id: koi_wire::endpoint_id_for(KOI_OFFER_OWNER, id, "127.0.0.1", self.port),
                generation: format!("{}:{}", self.host, self.operator_port),
                observer: "s2.endpoint".into(),
                kind: "http".into(),
                ok: ready,
                detail: detail.into(),
                ttl_ms: KOI_READINESS_TTL_MS,
            })
            .collect()
    }

    fn report(&self, reports: Vec<ReadinessReport>) -> Result<(), S2Error> {
        self.bridge
            .call(|c| async move {
                match c.report_readiness_batch(&reports).await {
                    Err(ClientError::Api { status: 404, .. }) => {
                        for report in &reports {
                            c.report_readiness(report).await?;
                        }
                        Ok(())
                    }
                    result => result.map(|_| ()),
                }
            })
            .map_err(api_error)
    }

    /// Periodic health refresh also detects a missed lifecycle event.
    pub fn update_health(&mut self, card: &MachineCard) {
        let _ = self.refresh(card, None);
    }

    fn report_health(&self, card: &MachineCard) -> Result<(), S2Error> {
        let endpoint_detail = format!(
            "{} s2 endpoint ready (mode={}, health={}, coverage={}, anomalies={})",
            self.host,
            card.mode.as_str(),
            card.health.as_str(),
            card.coverage.as_str(),
            card.anomalies
        );
        let mut reports = self.endpoint_reports(true, &endpoint_detail);

        let doctor_ok = card.health == CardHealth::Ok && card.coverage.is_complete();
        let doctor_detail = if doctor_ok {
            format!(
                "{} ok (0 anomalies, coverage={}, mode={})",
                self.host,
                card.coverage.as_str(),
                card.mode.as_str()
            )
        } else {
            match card.health {
                CardHealth::Attention => format!(
                    "{} attention ({} anomalies, coverage={}, mode={})",
                    self.host,
                    card.anomalies,
                    card.coverage.as_str(),
                    card.mode.as_str()
                ),
                CardHealth::Indeterminate | CardHealth::Ok => format!(
                    "{} indeterminate ({} anomalies, coverage={}, mode={})",
                    self.host,
                    card.anomalies,
                    card.coverage.as_str(),
                    card.mode.as_str()
                ),
            }
        };
        reports.push(ReadinessReport {
            observer: "s2.doctor".into(),
            kind: "doctor".into(),
            ok: doctor_ok,
            detail: doctor_detail,
            ..reports[0].clone()
        });
        self.report(reports)
    }

    /// Withdraw only this listener’s offers. If Koi is unavailable, their
    /// lease bounds the lifetime of an abandoned endpoint.
    pub fn shutdown(&self) {
        if self.shut_down.swap(true, Ordering::AcqRel) || self.renewed.is_none() {
            return;
        }
        let Some(info) = self.bridge.get_https_info() else {
            return;
        };
        if info.routes.iter().any(|r| {
            r.prefix == KOI_ROUTE_PREFIX && r.upstream != format!("127.0.0.1:{}", self.port)
        }) {
            return;
        }
        let _ = self
            .post_endpoint_readiness(false, &format!("{} s2 endpoint shutting down", self.host));
        let _ = self.replace(Vec::new());
    }
}

impl Drop for KoiRegistrar {
    fn drop(&mut self) {
        self.shutdown();
    }
}
