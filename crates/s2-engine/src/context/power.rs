use super::*;

pub(super) fn validate_intent(
    path: &NamespacePath,
    args: &[String],
    _dry: bool,
) -> Result<(), S2Error> {
    match path.canonical.as_str() {
        "system.power.reboot" | "system.power.shutdown" | "system.power.suspend" => {
            s2_spec::parse_power_delay_secs(args).map_err(|message| err(path, &message))?;
        }
        "system.power.cancel" => match args {
            [] => {}
            [value] if matches!(value.as_str(), "scope=os" | "scope=local") => {}
            _ => return Err(err(path, "Expected scope=local or scope=os")),
        },
        "system.power.wake" => match args {
            [target] if !target.trim().is_empty() => {}
            [target, broadcast]
                if s2_spec::parse_mac_address(
                    target
                        .strip_prefix("target=")
                        .or_else(|| target.strip_prefix("mac="))
                        .unwrap_or(target),
                )
                .is_ok()
                    && broadcast
                        .strip_prefix("broadcast=")
                        .is_some_and(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok()) => {}
            _ => {
                return Err(err(
                    path,
                    "Expected a cached host or MAC with optional broadcast address",
                ));
            }
        },
        _ => {}
    }
    Ok(())
}

impl S2Engine {
    fn run_power_policy(
        &self,
        path: &NamespacePath,
        request: crate::power_policy::Request,
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        let start = std::time::Instant::now();
        let report = self.adapter.power_policy(request)?;
        Ok(S2Response::NamespaceReceipt(s2_spec::NamespaceReceipt {
            namespace: path.canonical.clone(),
            verb: "run".into(),
            dry_run: dry,
            outcome: if dry { "preview" } else { "verified" }.into(),
            backend: report.provider.clone(),
            elevation_required: true,
            elapsed_ms: start.elapsed().as_millis() as u64,
            previous: None,
            current: Some(json!(report)),
            message: format!(
                "Power policy {} {}",
                report.operation,
                if dry { "preview" } else { "verified" }
            ),
            native_action: None,
            inspect_cmd: Some("s2 power.policy".into()),
        }))
    }

    pub(super) fn run_power(
        &self,
        path: &NamespacePath,
        args: &[String],
        dry: bool,
    ) -> Result<S2Response, S2Error> {
        let action = path
            .canonical
            .strip_prefix("system.power.")
            .ok_or_else(|| missing(path))?;
        use crate::power_policy::Request;
        let delay = match action {
            "policy.awake" => return self.run_power_policy(path, Request::Awake(!dry), dry),
            "policy.restore" => return self.run_power_policy(path, Request::Restore(!dry), dry),
            "wake" => {
                return self
                    .execute_power_wake(args, dry)
                    .map(S2Response::NamespaceReceipt);
            }
            "cancel" => 0,
            "suspend" if args.is_empty() => 1,
            "suspend" | "reboot" | "shutdown" => {
                s2_spec::parse_power_delay_secs(args).map_err(|message| S2Error::Parse {
                    message,
                    hint: format!("Try `s2 power plan {action} delay=5s`."),
                })?
            }
            _ => return Err(missing(path)),
        };
        self.adapter
            .power_action(
                if action == "cancel" && args == ["scope=os"] {
                    "cancel_os"
                } else {
                    action
                },
                delay,
                dry,
            )
            .map(S2Response::NamespaceReceipt)
            .map_err(|e| self.enrich_capability_unavailable(e))
    }

    pub(super) fn read_power(&self, read: Read<'_>) -> Result<S2Response, S2Error> {
        let Read {
            path,
            node,
            q,
            details,
            ..
        } = read;
        let name = node.path;
        match name {
            "system.power.policy" => self.value(
                path,
                json!(
                    self.adapter
                        .power_policy(crate::power_policy::Request::Inspect)?
                ),
            ),
            "system.power.wake_on_lan.inventory" => rows(
                self.caller_ring,
                path,
                &self.adapter.wol_nics()?,
                q,
                details,
            ),
            "system.power.wake_on_lan.cache" => {
                rows(self.caller_ring, path, &self.wol_cache.list(), q, details)
            }
            "system.thermal" | "system.thermal.pressure" => {
                let signals = conditions::observe(self.adapter.as_ref());
                let pressure = signals.iter().find(|r| r.id == "thermal.pressure");
                self.value(
                    path,
                    if name == "system.thermal" {
                        json!({"pressure":pressure.map(|r|&r.state),"evidence":pressure})
                    } else {
                        json!(pressure.map(|r| &r.state))
                    },
                )
            }
            "system.power" => {
                let (t, packs) = self.adapter.power_snapshot()?;
                let status = self.adapter.power_status()?;
                let summary = Power::new(&t, packs.as_deref(), &status);
                if q.is_some() {
                    return rows(self.caller_ring, path, &[summary], q, details);
                }
                let mut data = json!(status);
                data.as_object_mut()
                    .unwrap()
                    .extend(json!(summary).as_object().unwrap().clone());
                data["pending"] = data["pending_action"].clone();
                self.value(path, data)
            }
            "system.power.reboot_required"
            | "system.power.reboot_reasons"
            | "system.power.pending"
            | "system.power.sleep.supported" => {
                let p = self.adapter.power_status()?;
                self.value(
                    path,
                    match name {
                        "system.power.pending" => json!(p.pending_action),
                        "system.power.sleep.supported" => json!(p.supports_suspend),
                        "system.power.reboot_reasons" => json!(p.reboot_reasons),
                        _ => json!(p.reboot_required),
                    },
                )
            }
            "system.power.source"
            | "system.power.external.online"
            | "system.power.plan"
            | "system.power.governor"
            | "system.power.sleep.states"
            | "system.power.sleep.available"
            | "system.power.hibernate.available" => {
                let t = self
                    .adapter
                    .power_telemetry()?
                    .into_iter()
                    .next()
                    .ok_or_else(|| err(path, "No power signal"))?;
                if name == "system.power.source" {
                    return self.value(path, json!(source(&t)));
                }
                let k = match name {
                    "system.power.external.online" => "external_online",
                    "system.power.sleep.states" => "sleep_states",
                    "system.power.sleep.available" => "suspend_available",
                    "system.power.hibernate.available" => "hibernate_available",
                    _ => name.trim_start_matches("system.power."),
                };
                self.value(path, json!(t)[k].clone())
            }

            _ if name.starts_with(BAT) => self.battery_read(path, q, details),
            "system.power.coverage" => {
                let rows = readiness::coverage(self.adapter.as_ref())?;
                finish_typed_wire_query(
                    self.caller_ring,
                    &path.canonical,
                    "Capability Collection",
                    s2_spec::PowerCoverage::schema(),
                    &rows,
                    q.unwrap_or_default(),
                    details,
                )
            }
            "system.thermal.readings" => {
                let rows = self.adapter.thermal_readings();
                finish_typed_wire_query(
                    self.caller_ring,
                    &path.canonical,
                    "Capability Collection",
                    s2_spec::ThermalReading::schema(),
                    &rows,
                    q.unwrap_or_default(),
                    details,
                )
            }
            "system.power.inhibitors" => {
                let rows = self.adapter.power_inhibitors()?;
                finish_typed_wire_query(
                    self.caller_ring,
                    &path.canonical,
                    "Capability Collection",
                    s2_spec::PowerInhibitor::schema(),
                    &rows,
                    q.unwrap_or_default(),
                    details,
                )
            }
            "system.power.readiness" => {
                let rows = [self.adapter.power_readiness()?];
                finish_typed_wire_query(
                    self.caller_ring,
                    &path.canonical,
                    "Capability Collection",
                    s2_spec::PowerReadiness::schema(),
                    &rows,
                    q.unwrap_or_default(),
                    details,
                )
            }
            "system.power.history" => {
                let rows = self.adapter.power_history()?;
                finish_typed_wire_query(
                    self.caller_ring,
                    &path.canonical,
                    "Capability Collection",
                    s2_spec::PowerEvent::schema(),
                    &rows,
                    q.unwrap_or_default(),
                    details,
                )
            }

            _ => Err(err(path, "Unsupported read")),
        }
    }
    fn battery_read(
        &self,
        path: &NamespacePath,
        q: Option<WireQuery>,
        details: bool,
    ) -> Result<S2Response, S2Error> {
        let (t, packs) = self.adapter.power_snapshot()?;
        let summary = Battery::summary(&t, packs.as_deref());
        let packs = packs.or_else(|| (t.battery_present == Some(false)).then(Vec::new));
        let list = packs
            .as_ref()
            .map(|r| r.iter().map(Battery::pack).collect::<Vec<_>>());
        let inventory = || {
            list.as_deref()
                .ok_or_else(|| S2Error::CapabilityUnavailable {
                    namespace: path.canonical.clone(),
                    host: self.host_label(),
                    reason: "System pack enumeration unavailable".into(),
                    siblings: vec![BAT.into()],
                })
        };
        if let Some(k) = path.item_key.as_deref() {
            let mut found = inventory()?.iter().filter(|r| r.id.as_deref() == Some(k));
            let p = found
                .next()
                .filter(|_| found.next().is_none())
                .ok_or_else(|| missing(path))?;
            return self.leaf(path, BAT, json!(p));
        }
        let key = path
            .canonical
            .strip_prefix(BAT)
            .unwrap_or_default()
            .trim_start_matches('.');
        let mut data = json!(summary);
        data.as_object_mut().unwrap().remove("id");
        let complete = packs
            .as_ref()
            .is_some_and(|p| t.battery_count == Some(p.len() as u64));
        let (basis, confidence) = match key {
            "supported" => (t.support_basis(), t.support_confidence()),
            "present" | "" => match t.battery_present {
                Some(true) => ("present", "high"),
                Some(false) => ("absent", "high"),
                None => ("unresolved", "unknown"),
            },
            "inventory" if !complete => ("incomplete", "unknown"),
            "inventory" => ("enumerated", "high"),
            _ if !data[key].is_null() => ("observed", "high"),
            _ if t.battery_present == Some(false) => ("inapplicable", "high"),
            _ => ("unavailable", "unknown"),
        };
        let source = if key == "supported" {
            evidence::support_source(&t)
        } else {
            &t.backend
        };
        let mut signal = evidence::signal(basis, source, confidence);
        if details
            && t.battery_present.is_none()
            && t.battery_bound_drivers == Some(1)
            && t.battery_firmware_nodes == Some(1)
            && matches!(key, "present" | "")
        {
            signal.last_known = self.adapter.last_battery_presence();
        }
        if details {
            crate::gaps::explain(&path.canonical, &mut signal, Some(&t));
        }
        let result = if key == "inventory" {
            rows(self.caller_ring, path, inventory()?, q, details)?
        } else if key.is_empty() && q.is_some() {
            rows(self.caller_ring, path, &[summary], q, details)?
        } else if details && !key.is_empty() {
            self.value(
                path,
                json!({"value":data[key],"reason":basis,"backend":t.backend,"complete":complete,
                "support_basis":t.support_basis(),"firmware_nodes":t.battery_firmware_nodes,"bound_drivers":t.battery_bound_drivers}),
            )?
        } else {
            data["inventory"] = json!(list);
            data["complete"] = json!(complete);
            self.leaf(path, BAT, data)?
        };
        Ok(self.annotate(path, result, details, Some(signal)))
    }

    /// Executes or dry-run plans `system.power.wake <mac-or-cached-hostname>`.
    pub fn execute_power_wake(
        &self,
        args: &[String],
        dry_run: bool,
    ) -> Result<NamespaceReceipt, S2Error> {
        let raw_target = args
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| S2Error::Parse {
                message: "missing target for `system.power.wake`".into(),
                hint: "Pass a MAC address (`aa:bb:cc:dd:ee:ff`) or cached fleet hostname (e.g. `s2 power plan wake office-laptop`).".into(),
            })?;

        let raw_target = raw_target
            .strip_prefix("target=")
            .or_else(|| raw_target.strip_prefix("mac="))
            .unwrap_or(raw_target)
            .trim();

        let (mac_bytes, resolved_host, broadcast_ip) =
            if let Ok(mac) = s2_spec::parse_mac_address(raw_target) {
                let explicit_bcast = args.iter().skip(1).find_map(|a| {
                    a.trim()
                        .strip_prefix("broadcast=")
                        .map(|v| v.trim().to_owned())
                });
                (mac, None, explicit_bcast)
            } else if let Some(entry) = self.wol_cache.lookup_hostname(raw_target) {
                let mac = s2_spec::parse_mac_address(&entry.mac).map_err(|e| {
                    S2Error::Adapter(format!(
                        "cached MAC for `{}` is invalid: {e}",
                        entry.hostname
                    ))
                })?;
                (mac, Some(entry.hostname), entry.broadcast_ip)
            } else {
                return Err(S2Error::NotFound {
                    domain: "wol_cache".into(),
                    id: raw_target.to_owned(),
                });
            };

        let mac_fmt = s2_spec::format_mac_address(mac_bytes);
        let label = match &resolved_host {
            Some(h) => format!("{h} ({mac_fmt})"),
            None => mac_fmt.clone(),
        };
        let bcast_desc = broadcast_ip
            .as_deref()
            .map(|ip| format!("{ip}:9 + 255.255.255.255:9"))
            .unwrap_or_else(|| "255.255.255.255:9".to_owned());

        if dry_run {
            return Ok(NamespaceReceipt {
                namespace: "system.power.wake".into(),
                verb: "run".into(),
                dry_run: true,
                outcome: "planned_dry_run".into(),
                backend: "s2/wol-udp".into(),
                elevation_required: false,
                elapsed_ms: 0,
                previous: None,
                current: Some(serde_json::json!({
                    "target": label,
                    "mac": mac_fmt,
                    "destinations": bcast_desc,
                })),
                message: format!(
                    "[dry-run] Would broadcast 102-byte Wake-on-LAN magic packet for {label} via UDP {bcast_desc}."
                ),
                native_action: Some(format!("udp-wol-magic {mac_fmt} -> {bcast_desc}")),
                inspect_cmd: Some("s2 get power.wake_on_lan.inventory".into()),
            });
        }

        let destinations =
            send_wol_magic_packet(mac_bytes, broadcast_ip.as_deref()).map_err(S2Error::Adapter)?;

        Ok(NamespaceReceipt {
            namespace: "system.power.wake".into(),
            verb: "run".into(),
            dry_run: false,
            outcome: "applied".into(),
            backend: "s2/wol-udp".into(),
            elevation_required: false,
            elapsed_ms: 0,
            previous: None,
            current: Some(serde_json::json!({
                "target": label,
                "mac": mac_fmt,
                "destinations": destinations,
            })),
            message: format!(
                "Sent 102-byte Wake-on-LAN magic packet for {label} to {}.",
                destinations.join(", ")
            ),
            native_action: Some(format!(
                "udp-wol-magic {mac_fmt} -> {}",
                destinations.join(", ")
            )),
            inspect_cmd: Some("s2 peer.inventory".into()),
        })
    }
}

#[cfg(test)]
use s2_spec::{BatteryReading, PowerTelemetry};

#[test]
fn complete_and_partial_battery_evidence() {
    let mut t = PowerTelemetry {
        battery_supported: Some(true),
        ..Default::default()
    };
    let absent = Battery::summary(&t, None);
    assert_eq!(
        (absent.supported, absent.present, absent.count),
        (Some(true), None, None)
    );
    let mut packs = [
        BatteryReading {
            energy_wh: Some(10.),
            full_wh: Some(20.),
            state: Some("discharging".into()),
            watts: Some(5.),
            cycle_count: Some(15),
            ..Default::default()
        },
        BatteryReading {
            energy_wh: Some(60.),
            full_wh: Some(80.),
            state: Some("discharging".into()),
            watts: Some(15.),
            ..Default::default()
        },
    ];
    crate::battery::enrich(&mut t, &packs);
    let b = Battery::summary(&t, Some(&packs));
    assert_eq!(
        (b.charge, b.capacity, b.runtime, b.cycles, b.draw),
        (Some(70.), Some(100.), Some(12600), None, Some(20.))
    );
    packs[0].state = Some("charging".into());
    let mixed = Battery::summary(&t, Some(&packs));
    assert_eq!(
        (mixed.state.as_deref(), mixed.draw, mixed.runtime),
        (Some("mixed"), None, None)
    );
    assert_eq!(Battery::pack(&packs[0]).draw, Some(-5.));
}
