use super::*;
/// Opportunistic lifecycle registrar for `s2 serve` against a local Koi daemon.
///
/// Registers the `s2` MeshHttps reverse-proxy route, `s2-web` + `s2-mcp` service offers,
/// and periodic `s2.doctor` readiness evidence. Dropping or calling [`KoiRegistrar::shutdown`]
/// cleans up the route and session offers exactly once.
pub struct KoiRegistrar {
    bridge: KoiBridge,
    host: String,
    port: u16,
    space_name: String,
    s2_https_url: Option<String>,
    route_registered: bool,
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
            space_name: String::new(),
            s2_https_url: None,
            route_registered: false,
            published_instance: None,
            shut_down: AtomicBool::new(false),
        })
    }

    /// Reconcile both session offers before refreshing readiness. Return true
    /// only when an offer replacement was acknowledged. The lifecycle event
    /// is a wakeup, never authority to publish to a different Koi instance.
    pub fn refresh(
        &mut self,
        card: &MachineCard,
        ready_instance: Option<&str>,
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
        // Koi persists operator mappings. Reconnecting must never overwrite
        // an operator edit or point the route at the Local console.
        let initial_route = if !self.route_registered {
            let req = KoiRoutePutRequest {
                prefix: KOI_ROUTE_PREFIX,
                upstream: upstream.clone(),
                path: "",
                loopback_only: false,
            };
            let payload = serde_json::to_vec(&req)
                .map_err(|_| S2Error::Adapter("Invalid Koi route".into()))?;
            let bytes = self
                .bridge
                .call(|c| async move {
                    c.request_bytes("PUT", "/v1/routes", Some(payload), None)
                        .await
                })
                .map_err(api_error)?;
            let row = serde_json::from_slice(&bytes)
                .map_err(|_| S2Error::Adapter("Invalid Koi route response".into()))?;
            self.route_registered = true;
            extract_route_url(Some(&row))
        } else {
            None
        };
        let info = self
            .bridge
            .get_https_info()
            .ok_or_else(|| S2Error::Adapter("Koi HTTPS state unavailable".into()))?;
        if self.host.is_empty() {
            self.host = [card.id.as_str(), &info.machine_name, "localhost"]
                .into_iter()
                .map(str::trim)
                .find(|s| !s.is_empty())
                .unwrap_or("localhost")
                .to_ascii_lowercase();
        }
        self.space_name = info.space_name.trim().to_owned();
        let route = info
            .routes
            .iter()
            .find(|r| r.prefix.eq_ignore_ascii_case(KOI_ROUTE_PREFIX));
        if route.is_some_and(|r| r.upstream != upstream) {
            return Err(S2Error::Adapter(
                "Koi route belongs to another listener".into(),
            ));
        }
        let url = if !info.active {
            None
        } else {
            match route {
                Some(row) if !row.loopback_only => Some(row.url.trim().to_owned()),
                Some(_) => None,
                None => initial_route,
            }
            .filter(|s| s.starts_with("https://") && !s.contains(['<', '>']))
        };
        // Without an instance ID, periodic owner replacement is the only
        // reliable way to recover a restart between two successful probes.
        let replace = ready_instance.is_some()
            || status.instance_id.is_empty()
            || self.published_instance.as_deref() != Some(status.instance_id.as_str())
            || self.s2_https_url != url;
        if replace {
            self.published_instance = None;
            self.publish(url.as_deref())?;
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
            self.s2_https_url = url;
            self.published_instance = Some(status.instance_id);
        }
        self.report_health(card)?;
        Ok(replace)
    }

    fn publish(&self, url: Option<&str>) -> Result<(), S2Error> {
        let host = &self.host;
        let port = self.port;
        let generation = format!("{host}:{port}");
        let web_project = url
            .map(str::to_owned)
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        let mcp_project = format!("{}/mcp", web_project.trim_end_matches('/'));
        let exposure = if url.is_some() {
            ExposurePolicy::MeshHttps
        } else {
            ExposurePolicy::LocalOnly
        };
        let offer = |stable_id: &str, service: &str, kind: &str, project| OfferSpec {
            stable_id: stable_id.into(),
            generation: generation.clone(),
            service_name: service.into(),
            kind: kind.into(),
            host: host.clone(),
            address: "127.0.0.1".into(),
            port,
            locality: Locality::Loopback,
            network_scope: "loopback".into(),
            scheme: "http".into(),
            project,
            exposure,
            lifetime: Lifetime::Session,
            lease_ttl_ms: None,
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
                generation: format!("{}:{}", self.host, self.port),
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
            card.id,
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
                card.id,
                card.coverage.as_str(),
                card.mode.as_str()
            )
        } else {
            match card.health {
                CardHealth::Attention => format!(
                    "{} attention ({} anomalies, coverage={}, mode={})",
                    card.id,
                    card.anomalies,
                    card.coverage.as_str(),
                    card.mode.as_str()
                ),
                CardHealth::Indeterminate | CardHealth::Ok => format!(
                    "{} indeterminate ({} anomalies, coverage={}, mode={})",
                    card.id,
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

    /// Marks the S² endpoint unavailable, removes the `s2` route, and clears session offers on Koi
    /// (idempotent; also invoked on `Drop`).
    pub fn shutdown(&self) {
        if self.shut_down.swap(true, Ordering::AcqRel) || !self.route_registered {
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
        let _ = self
            .bridge
            .call(|c| async move { c.request_bytes("DELETE", "/v1/routes/s2", None, None).await });
        let _ = self.replace(Vec::new());
    }
}

impl Drop for KoiRegistrar {
    fn drop(&mut self) {
        self.shutdown();
    }
}
