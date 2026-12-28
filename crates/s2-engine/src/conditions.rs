//! Interpret evidence first. Readiness and placement project only relevant findings.
use crate::{
    S2Engine, SystemAdapter,
    readiness::{History, PlacementFacts},
};
use s2_spec::{
    Condition, MemoryMedium, PowerStatus, PowerTelemetry, ThermalPressure,
    conditions::{draining, graphics_memory, memory_pressure},
};

pub(super) struct PowerConditions {
    pub supply: Condition,
    pub reserve: Condition,
    pub continuity: Condition,
    pub schedule: Condition,
    pub reboot: Condition,
}

pub(super) struct Verdict {
    pub state: &'static str,
    pub reason: String,
    pub causes: Option<String>,
    pub schedule_only: Option<bool>,
}

impl PowerConditions {
    pub fn derive(p: &PowerTelemetry, s: Option<&PowerStatus>, h: Option<&History>) -> Self {
        let src = "power.telemetry";
        let supply = match p.source.as_deref() {
            Some("external") => Condition::new(
                "power.supply",
                "external",
                "info",
                "high",
                "External power is online.",
                src,
            ),
            Some("battery") => Condition::new(
                "power.supply",
                "battery",
                "warning",
                "high",
                "The system is running on battery.",
                src,
            ),
            _ => Condition::unknown("power.supply", "No current supply signal.", src)
                .limited("An empty battery inventory does not prove mains power."),
        };
        let reserve = if draining(p.source.as_deref(), p.battery_state.as_deref()) {
            let critical =
                p.battery_critical == Some(true) || p.battery_percent.is_some_and(|n| n <= 5.);
            let mut evidence = "Running on battery.".to_owned();
            if p.battery_state.as_deref() == Some("discharging") {
                evidence = "The battery is discharging.".into();
            }
            if let Some(n) = p.battery_percent {
                evidence.push_str(&format!(" {n:.1}% remaining."));
            }
            if p.battery_critical == Some(true) {
                evidence.push_str(" Critical charge reported.");
            }
            if let Some(m) = p.time_remaining_minutes {
                evidence.push_str(&format!(" Estimated {m} minutes left."));
            }
            Condition::new(
                "battery.reserve",
                if critical { "critical" } else { "draining" },
                if critical { "critical" } else { "warning" },
                "high",
                evidence,
                src,
            )
            .limited("Runtime depends on draw. Critical charge or 5% and below blocks placement.")
        } else if p.battery_present == Some(false) {
            Condition::new(
                "battery.reserve",
                "inapplicable",
                "info",
                "high",
                "No system battery detected.",
                src,
            )
        } else if p.battery_present == Some(true) && p.source.is_none() {
            Condition::new(
                "battery.reserve",
                "supply_unknown",
                "unknown",
                "low",
                "Battery present but the supply is unknown.",
                src,
            )
        } else if p.battery_present == Some(true) {
            match p.battery_state.as_deref() {
                Some("charging") => Condition::new(
                    "battery.reserve",
                    "charging",
                    "info",
                    "high",
                    "Battery charging on external power.",
                    src,
                ),
                Some("full") => Condition::new(
                    "battery.reserve",
                    "full",
                    "info",
                    "high",
                    "Battery reports full charge.",
                    src,
                ),
                _ => Condition::unknown("battery.reserve", "No current charge state.", src),
            }
        } else {
            Condition::unknown("battery.reserve", "Battery presence is unknown.", src)
        };
        let continuity = match h {
            None => Condition::unknown(
                "continuity.reliability",
                "No prior session could be assessed.",
                "power.history",
            ),
            Some(h) => {
                let (state, severity, confidence) = if S2Engine::continuity_critical()
                    .matches(h)
                    .expect("static critical continuity rule")
                {
                    ("concerning", "critical", "high")
                } else if h.unclean == 1 {
                    ("interrupted", "warning", "medium")
                } else if S2Engine::continuity_stable()
                    .matches(h)
                    .expect("static stable continuity rule")
                {
                    ("stable", "info", "medium")
                } else {
                    ("unknown", "unknown", "low")
                };
                Condition::new("continuity.reliability",state,severity,confidence,format!("{} unclean endings in {} recent sessions. {} missing end records.",h.unclean,h.checked,h.missing),"power.history")
                    .limited("Up to three prior sessions. History cannot identify the cause of an interruption.")
            }
        };
        let schedule = match s {
            None => Condition::unknown(
                "power.schedule",
                "The schedule could not be checked.",
                "power",
            ),
            Some(s) if s.pending_action.is_some() => Condition::new(
                "power.schedule",
                "pending",
                "warning",
                "high",
                "A power action is scheduled.",
                "power",
            ),
            Some(_) => Condition::new(
                "power.schedule",
                "clear",
                "info",
                "high",
                "No S² power action scheduled.",
                "power",
            ),
        };
        let reboot = match s {
            None => Condition::unknown(
                "maintenance.reboot",
                "Reboot status unavailable.",
                "power.reboot_required",
            ),
            Some(s) if s.reboot_required => Condition::new(
                "maintenance.reboot",
                "required",
                "warning",
                "high",
                "The OS reports a pending reboot.",
                "power.reboot_required",
            ),
            Some(_) => Condition::new(
                "maintenance.reboot",
                "clear",
                "info",
                "high",
                "The OS reports no pending reboot.",
                "power.reboot_required",
            ),
        };
        Self {
            supply,
            reserve,
            continuity,
            schedule,
            reboot,
        }
    }

    pub fn workload(&self) -> Verdict {
        let scheduled = self.schedule.state == "pending";
        let mut reasons = Vec::new();
        let mut causes = Vec::new();
        let mut include = |c: &Condition, reason: &str| {
            causes.push(c.id.clone());
            reasons.push(reason.to_owned());
        };
        if scheduled {
            include(&self.schedule, &self.schedule.evidence);
        }
        if self.reboot.state == "required" {
            include(&self.reboot, &self.reboot.evidence);
        }
        match self.continuity.state.as_str() {
            "concerning" => include(
                &self.continuity,
                "Repeated unclean session endings in recent history.",
            ),
            "interrupted" => include(&self.continuity, "One recent session ended uncleanly."),
            _ => {}
        }
        match self.reserve.state.as_str() {
            "critical" => include(
                &self.reserve,
                "Battery at or below 5% or reporting critical charge while discharging.",
            ),
            "draining" => include(
                &self.reserve,
                "Running on battery. Compare runtime with the job duration.",
            ),
            "supply_unknown" => include(&self.reserve, &self.reserve.evidence),
            _ => {}
        }
        let facts = PlacementFacts {
            scheduled,
            critical_battery: self.reserve.state == "critical",
            repeated_interruptions: self.continuity.state == "concerning",
            warning: !causes.is_empty(),
            complete: self.schedule.state != "unknown" && self.continuity.state != "unknown",
        };
        let state = if S2Engine::placement_blocker()
            .matches(&facts)
            .expect("static placement blocker")
        {
            "hold"
        } else if S2Engine::placement_ready()
            .matches(&facts)
            .expect("static readiness rule")
        {
            reasons.push(
                "No recent interruption, battery warning or pending power action observed.".into(),
            );
            "clear"
        } else if !causes.is_empty() {
            "review"
        } else if self.schedule.state == "unknown" {
            causes.extend([self.schedule.id.clone(), self.reboot.id.clone()]);
            reasons.push("Reboot and scheduled-action status unavailable.".into());
            "unknown"
        } else {
            causes.push(self.continuity.id.clone());
            reasons.push(self.continuity.evidence.clone());
            "unknown"
        };
        Verdict {
            state,
            reason: reasons.join(" "),
            causes: (!causes.is_empty()).then(|| causes.join(",")),
            schedule_only: scheduled
                .then_some(!facts.critical_battery && !facts.repeated_interruptions),
        }
    }
}

pub(super) fn observe(adapter: &dyn SystemAdapter) -> Vec<Condition> {
    let (r, signals) = crate::readiness::conditions(adapter);
    project(adapter, r, signals)
}

pub(super) fn project(
    adapter: &dyn SystemAdapter,
    r: s2_spec::PowerReadiness,
    signals: PowerConditions,
) -> Vec<Condition> {
    let mut rows = vec![
        signals.supply,
        signals.reserve,
        signals.continuity,
        signals.schedule,
        signals.reboot,
    ];
    for (id, state, evidence) in [
        ("sleep.availability", r.sleep, r.sleep_reason),
        ("wake.availability", r.wake, r.wake_reason),
    ] {
        let (severity, confidence) = match state.as_str() {
            "unknown" => ("unknown", "low"),
            "blocked" | "pending" | "review" => ("warning", "high"),
            _ => ("info", "high"),
        };
        rows.push(Condition::new(
            id,
            &state,
            severity,
            confidence,
            evidence,
            "power.readiness",
        ));
    }
    let thermal = ThermalPressure::dominant(
        [
            ("cpu", r.cpu_thermal, r.cpu_temperature_c, r.cpu_headroom_c),
            ("gpu", r.gpu_thermal, r.gpu_temperature_c, r.gpu_headroom_c),
            (
                "zone",
                r.zone_thermal,
                r.zone_temperature_c,
                r.zone_headroom_c,
            ),
        ]
        .iter()
        .filter_map(|(name, state, temp, margin)| {
            Some((*name, state.as_deref()?, (*temp)?, *margin))
        }),
    );
    rows.push(ThermalPressure::condition(thermal.as_ref()));
    let pools = adapter.memory_pools().unwrap_or_default();
    rows.push(memory_pressure(
        pools.iter().find(|p| p.medium == MemoryMedium::dram),
    ));
    rows.push(graphics_memory(&pools));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureAdapter, S2Engine, S2Response};
    #[test]
    fn condition_queries_share_the_readiness_evidence() {
        let engine = S2Engine::isolated(std::sync::Arc::new(FixtureAdapter));
        let rows = |cmd| match engine.execute_str(cmd).unwrap() {
            S2Response::QueryResult { rows, .. } => rows,
            _ => panic!(),
        };
        let all = rows("condition.inventory");
        assert_eq!(all.len(), 10);
        let ids: std::collections::HashSet<_> =
            all.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), all.len());
        let one = rows("condition.inventory where id=maintenance.reboot --details");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0]["state"], "required");
        assert_eq!(
            rows("system.condition.inventory where domain=maintenance select state,severity"),
            vec![serde_json::json!({"state":"required","severity":"warning"})]
        );
        let power = rows("power.readiness");
        assert_eq!(one[0]["id"], power[0]["workload_conditions"]);
        assert_eq!(
            rows("condition.inventory where id=continuity.reliability")[0]["state"],
            power[0]["continuity"]
        );
        assert!(engine.execute_str("condition[unknown.missing]").is_err());
        assert!(
            crate::parse_command_str(
                "watch system.condition.inventory where severity=critical select id,state"
            )
            .is_ok()
        );
    }
    #[test]
    fn absence_does_not_claim_external_supply() {
        let mut p = PowerTelemetry {
            battery_present: Some(false),
            ..Default::default()
        };
        let a = PowerConditions::derive(&p, None, None);
        assert_eq!(
            (a.reserve.state.as_str(), a.supply.state.as_str()),
            ("inapplicable", "unknown")
        );
        p.battery_present = Some(true);
        assert_eq!(
            PowerConditions::derive(&p, None, None).workload().state,
            "review"
        );
        p.source = Some("external".into());
        p.battery_state = Some("discharging".into());
        p.battery_percent = Some(4.);
        let a = PowerConditions::derive(&p, None, None);
        assert_eq!(a.reserve.severity, "critical");
        assert_eq!(a.workload().state, "hold");
    }
}
