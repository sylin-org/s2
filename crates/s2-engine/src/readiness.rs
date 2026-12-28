//! Read-only power guidance. No wake packets, diagnostic scans, background
//! sampling, or implicit changes to admission or execution policy.
use crate::{PowerAdapter, S2Error, conditions::PowerConditions};
use s2_spec::{PowerEvent, PowerInhibitor, PowerReadiness, PowerStatus, PowerTelemetry};

use linqr::prelude::{Queryable, Rule};

/// Facts used by placement, after interpretation of the raw observations.
#[derive(Clone, Debug, Default, Queryable)]
pub struct PlacementFacts {
    pub scheduled: bool,
    pub critical_battery: bool,
    pub repeated_interruptions: bool,
    pub warning: bool,
    pub complete: bool,
}

impl crate::S2Engine {
    pub fn continuity_critical() -> Rule<History> {
        History::rule(|h| h.unclean >= 2)
    }

    pub fn continuity_stable() -> Rule<History> {
        History::rule(|h| h.unclean == 0 && h.missing == 0 && h.checked >= 2)
    }

    pub fn placement_blocker() -> Rule<PlacementFacts> {
        PlacementFacts::rule(|p| p.scheduled || p.critical_battery || p.repeated_interruptions)
    }

    pub fn placement_ready() -> Rule<PlacementFacts> {
        PlacementFacts::rule(|p| p.complete && !p.warning).except(&Self::placement_blocker())
    }
}

pub(super) fn observe(adapter: &(impl PowerAdapter + ?Sized)) -> Result<PowerReadiness, S2Error> {
    snapshot(adapter).map(|s| s.0)
}

fn snapshot(
    adapter: &(impl PowerAdapter + ?Sized),
) -> Result<(PowerReadiness, Vec<s2_spec::ThermalReading>, PowerTelemetry), S2Error> {
    let telemetry = adapter.power_telemetry()?;
    let power = telemetry
        .first()
        .ok_or_else(|| S2Error::CapabilityUnavailable {
            namespace: "system.power.readiness".into(),
            host: adapter.info().adapter_id,
            reason: "No power telemetry row was returned".into(),
            siblings: vec!["system.power.telemetry".into()],
        })?;
    let (result, readings, _) = collect(adapter, power);
    Ok((result, readings, power.clone()))
}

pub(super) fn conditions(
    adapter: &(impl PowerAdapter + ?Sized),
) -> (PowerReadiness, PowerConditions) {
    // An unavailable source must not hide observations from independent probes.
    let power = adapter
        .power_telemetry()
        .ok()
        .and_then(|v| v.into_iter().next())
        .unwrap_or_default();
    let (r, _, c) = collect(adapter, &power);
    (r, c)
}

pub(super) fn collect(
    adapter: &(impl PowerAdapter + ?Sized),
    power: &PowerTelemetry,
) -> (
    PowerReadiness,
    Vec<s2_spec::ThermalReading>,
    PowerConditions,
) {
    let status = adapter.power_status().ok();
    let locks = adapter.power_inhibitors().ok();
    let events = adapter.power_history().ok();
    let (mut result, causes) =
        interpret(power, status.as_ref(), locks.as_deref(), events.as_deref());
    let readings = adapter.thermal_readings();
    let hottest = |kind: &str| {
        s2_spec::ThermalPressure::dominant(
            readings
                .iter()
                .filter(|r| r.component == kind)
                .map(|r| (kind, r.state.as_str(), r.temperature_c, r.headroom_c)),
        )
    };
    if let Some(r) = hottest("cpu") {
        result.cpu_thermal = Some(r.state.clone());
        result.cpu_temperature_c = Some(r.temperature_c);
        result.cpu_headroom_c = r.headroom_c;
    }
    if let Some(r) = hottest("gpu") {
        result.gpu_thermal = Some(r.state.clone());
        result.gpu_temperature_c = Some(r.temperature_c);
        result.gpu_headroom_c = r.headroom_c;
    }
    if let Some(r) = hottest("zone") {
        result.zone_thermal = Some(r.state.clone());
        result.zone_temperature_c = Some(r.temperature_c);
        result.zone_headroom_c = r.headroom_c;
    }
    (result, readings, causes)
}

pub(super) fn coverage(
    adapter: &(impl PowerAdapter + ?Sized),
) -> Result<Vec<s2_spec::PowerCoverage>, S2Error> {
    let (r, thermal, power) = snapshot(adapter)?;
    let mut rows = coverage_rows(&r, &thermal, &power.backend);
    rows.push(s2_spec::PowerCoverage {
        os: power.backend.split('/').next().unwrap_or_default().into(),
        capability: "battery.supported".into(),
        state: power.support_basis().into(),
        backend: Some(power.backend.clone()),
        reason: format!(
            "{} confidence in battery support. Presence requires independent live evidence.",
            power.support_confidence()
        ),
    });
    Ok(rows)
}

fn coverage_rows(
    r: &PowerReadiness,
    thermal: &[s2_spec::ThermalReading],
    backend: &str,
) -> Vec<s2_spec::PowerCoverage> {
    let mut rows = Vec::new();
    let os = backend.split('/').next().unwrap_or_default();
    let mut add = |name: &str, state: &str, source: Option<&str>, reason: &str| {
        rows.push(s2_spec::PowerCoverage {
            os: os.into(),
            capability: name.into(),
            state: state.into(),
            backend: source.map(str::to_owned),
            reason: reason.into(),
        });
    };
    for kind in ["cpu", "gpu", "zone"] {
        let name = format!("thermal.{kind}");
        let mut sources = thermal
            .iter()
            .filter(|x| x.component == kind)
            .map(|x| x.backend.as_str())
            .collect::<Vec<_>>();
        sources.sort_unstable();
        sources.dedup();
        let measured = thermal
            .iter()
            .filter(|x| x.component == kind)
            .any(|x| x.headroom_c.is_some());
        if sources.is_empty() {
            add(
                &name,
                "unavailable",
                None,
                "No temperature returned by the current OS probes.",
            )
        } else if measured {
            add(
                &name,
                "available",
                Some(&sources.join(", ")),
                "A sensor reports temperature and a device limit.",
            )
        } else {
            add(
                &name,
                "partial",
                Some(&sources.join(", ")),
                "Temperature observed without a device limit.",
            )
        }
    }
    if let Some(t) = thermal.iter().find(|t| t.throttled.is_some()) {
        add(
            "thermal.throttling",
            "available",
            Some(&t.backend),
            "Current slowdown signal reported for at least one sensor.",
        );
    } else {
        add(
            "thermal.throttling",
            "unavailable",
            None,
            "No current slowdown signal.",
        );
    }
    match r.battery_present {
        Some(true) => add(
            "battery",
            "available",
            Some(backend),
            "System battery detected.",
        ),
        Some(false) => add(
            "battery",
            "absent",
            Some(backend),
            "No system battery detected.",
        ),
        None => add(
            "battery",
            "unavailable",
            Some(backend),
            "Battery presence is unknown.",
        ),
    }
    for (name, seen) in [
        ("battery.charge", r.battery_percent.is_some()),
        ("battery.health", r.battery_health_percent.is_some()),
        ("battery.runtime", r.time_remaining_minutes.is_some()),
        ("battery.rate", r.battery_watts.is_some()),
        ("battery.time_to_full", r.time_to_full_minutes.is_some()),
        ("battery.energy", r.energy_wh.is_some()),
        ("source", r.source.is_some()),
        ("suspend", r.suspend_available.is_some()),
        ("hibernate", r.hibernate_available.is_some()),
        ("wake", r.wol_enabled_nics.is_some()),
        ("inhibitors", r.sleep_blocks.is_some()),
        ("history", r.history_records.is_some()),
    ] {
        let src = (!matches!(name, "wake" | "inhibitors" | "history")).then_some(backend);
        if name.starts_with("battery.") && r.battery_present == Some(false) {
            add(name, "not_applicable", src, "No system battery detected.");
        } else if seen {
            add(name, "available", src, "The OS returned evidence.")
        } else if (name == "battery.runtime"
            && matches!(r.battery_state.as_deref(), Some("charging" | "full")))
            || (name == "battery.time_to_full"
                && matches!(r.battery_state.as_deref(), Some("discharging" | "full")))
        {
            add(
                name,
                "not_applicable",
                src,
                "Estimate does not apply in the current charge state.",
            );
        } else {
            add(
                name,
                "unavailable",
                src,
                "The OS returned no usable evidence.",
            );
        }
    }
    rows
}

#[derive(Default)]
struct Locks {
    blocks: u64,
    delays: u64,
    requests: u64,
    conditional: bool,
}

fn sleep_locks(rows: &[PowerInhibitor]) -> Locks {
    let mut locks = Locks::default();
    for row in rows {
        match (row.scope.as_str(), row.effect.as_str()) {
            ("sleep", "block") => locks.blocks += 1,
            ("sleep", "delay") => locks.delays += 1,
            ("sleep", _) => locks.conditional = true,
            ("idle_sleep", "request") | ("idle", "block" | "block-weak") => locks.requests += 1,
            _ => {}
        }
    }
    locks
}

fn sleep(
    power: &PowerTelemetry,
    status: Option<&PowerStatus>,
    locks: Option<&Locks>,
) -> (&'static str, &'static str) {
    if power.suspend_available == Some(false) {
        return ("unavailable", "The OS does not offer suspend.");
    }
    if status.is_some_and(|s| s.pending_action.is_some()) {
        return ("pending", "A scheduled power action is pending.");
    }
    if locks.is_some_and(|l| l.blocks > 0) {
        return ("blocked", "An application holds an explicit sleep block.");
    }
    if power.suspend_available.is_none() {
        return ("unknown", "Suspend availability could not be established.");
    }
    let Some(l) = locks else {
        return ("unknown", "Sleep inhibitor evidence is unavailable.");
    };
    if status.is_none() {
        return ("unknown", "Scheduled power actions could not be checked.");
    }
    if l.conditional {
        (
            "review",
            "A sleep lock depends on the caller or has an unknown effect.",
        )
    } else if l.requests > 0 {
        (
            "requested",
            "An active request affects automatic idle sleep.",
        )
    } else if l.delays > 0 {
        (
            "delayed",
            "Cleanup delays are registered. No explicit sleep block was found.",
        )
    } else {
        (
            "ready",
            "Suspend is available and no sleep blockers were observed.",
        )
    }
}

fn wake(status: Option<&PowerStatus>) -> (&'static str, &'static str, Option<u64>) {
    let nics = status.map(|s| s.wol_nics.as_slice()).unwrap_or_default();
    let enabled = nics.iter().filter(|n| n.wol_enabled == Some(true)).count() as u64;
    let unknown = nics
        .iter()
        .any(|n| n.wol_enabled.is_none() && n.wol_capable != Some(false));
    if enabled > 0 {
        (
            "configured",
            "At least one adapter reports magic-packet wake enabled. Delivery is untested.",
            Some(enabled),
        )
    } else if nics.is_empty() || unknown {
        (
            "unknown",
            "No enabled adapter was confirmed and wake settings are incomplete.",
            None,
        )
    } else if nics.iter().all(|n| n.wol_capable == Some(false)) {
        (
            "unsupported",
            "No observed adapter supports magic-packet wake.",
            Some(0),
        )
    } else {
        (
            "disabled",
            "Magic-packet wake is off on the observed adapters.",
            Some(0),
        )
    }
}

#[derive(Clone, Debug, Default, Queryable)]
pub struct History {
    pub checked: u64,
    pub unclean: u64,
    total: u64,
    pub(super) missing: u64,
}

// Both adapters supply newest-first evidence. Linux marks the *older* boot
// with the outcome of that session. Windows reports event 41 on the *next*
// boot. A request or a gap between boots cannot establish a clean shutdown.
fn history(rows: &[PowerEvent]) -> Option<History> {
    let mut h = History::default();
    let mut newer_boot = false;
    let mut restart_marker = false;
    let mut shutdown = false;
    let mut at_newer_boot = false;
    for row in rows {
        match row.event.as_str() {
            "unexpected_restart" => {
                restart_marker = true;
                h.total += 1;
            }
            "shutdown" | "shutdown_started" => shutdown = true,
            "boot" => {
                let interrupted = row.evidence == "session_ended_uncleanly";
                h.total += u64::from(interrupted);
                if newer_boot && h.checked < 3 {
                    h.checked += 1;
                    if interrupted || at_newer_boot {
                        h.unclean += 1;
                    } else if !shutdown {
                        h.missing += 1;
                    }
                }
                newer_boot = true;
                at_newer_boot = restart_marker;
                restart_marker = false;
                shutdown = false;
            }
            _ => {}
        }
    }
    // A Windows restart marker still identifies an interrupted session if the older boot fell out of the log.
    if h.checked < 3 && (at_newer_boot || restart_marker) {
        h.checked += 1;
        h.unclean += 1;
    }
    (h.checked > 0).then_some(h)
}

#[cfg(test)]
fn assess(
    p: &PowerTelemetry,
    status: Option<&PowerStatus>,
    inhibitors: Option<&[PowerInhibitor]>,
    events: Option<&[PowerEvent]>,
) -> PowerReadiness {
    interpret(p, status, inhibitors, events).0
}

fn interpret(
    p: &PowerTelemetry,
    status: Option<&PowerStatus>,
    inhibitors: Option<&[PowerInhibitor]>,
    events: Option<&[PowerEvent]>,
) -> (PowerReadiness, PowerConditions) {
    let l = inhibitors.map(sleep_locks);
    let h = events.and_then(history);
    let (sleep, sleep_reason) = sleep(p, status, l.as_ref());
    let (wake, wake_reason, wol_enabled_nics) = wake(status);
    let conditions = PowerConditions::derive(p, status, h.as_ref());
    let verdict = conditions.workload();
    (
        PowerReadiness {
            workload_conditions: verdict.causes,
            supply: Some(conditions.supply.state.clone()),
            reserve: Some(conditions.reserve.state.clone()),
            continuity: Some(conditions.continuity.state.clone()),
            cpu_thermal: None,
            cpu_temperature_c: None,
            cpu_headroom_c: None,
            gpu_thermal: None,
            gpu_temperature_c: None,
            gpu_headroom_c: None,
            zone_thermal: None,
            zone_temperature_c: None,
            zone_headroom_c: None,
            battery_count: p.battery_count,
            battery_health_percent: p.battery_health_percent,
            battery_watts: p.battery_watts,
            battery_critical: p.battery_critical,
            time_to_full_minutes: p.time_to_full_minutes,
            energy_wh: p.energy_wh,
            full_wh: p.full_wh,
            design_wh: p.design_wh,
            cycle_count: p.cycle_count,
            sleep: sleep.into(),
            sleep_reason: sleep_reason.into(),
            wake: wake.into(),
            wake_reason: wake_reason.into(),
            wol_enabled_nics,
            workload: verdict.state.into(),
            workload_reason: verdict.reason,
            suspend_available: p.suspend_available,
            hibernate_available: p.hibernate_available,
            sleep_blocks: l.as_ref().map(|l| l.blocks),
            sleep_delays: l.as_ref().map(|l| l.delays),
            idle_requests: l.as_ref().map(|l| l.requests),
            reboot_required: status.map(|s| s.reboot_required),
            pending_action_at_ms: status
                .and_then(|s| s.pending_action.as_ref())
                .map(|a| a.executes_at_ms),
            schedule_only_hold: verdict.schedule_only,
            battery_present: p.battery_present,
            battery_state: p.battery_state.clone(),
            pending_action: status
                .and_then(|s| s.pending_action.as_ref())
                .map(|a| a.action.clone()),
            source: p.source.clone(),
            battery_percent: p.battery_percent,
            time_remaining_minutes: p.time_remaining_minutes,
            sessions_checked: h.as_ref().map(|h| h.checked),
            unclean_recent: h.as_ref().map(|h| h.unclean),
            unclean_total: h.as_ref().map(|h| h.total),
            history_records: events.map(|r| r.len() as u64),
            observed_at_ms: crate::adapter::now_epoch_ms(),
        },
        conditions,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use s2_spec::{PendingPowerAction, WolNicInfo};
    fn telemetry() -> PowerTelemetry {
        PowerTelemetry {
            suspend_available: Some(true),
            ..Default::default()
        }
    }
    fn log(events: &str) -> Vec<PowerEvent> {
        events
            .chars()
            .map(|e| {
                let (kind, detail) = match e {
                    'b' => ("boot", "recorded"),
                    'x' => ("boot", "session_ended_uncleanly"),
                    'r' => ("unexpected_restart", "kernel_power_41"),
                    's' => ("shutdown", "recorded"),
                    'p' => ("shutdown_requested", "user32_1074"),
                    _ => unreachable!(),
                };
                PowerEvent::new(kind, "", detail, "fixture")
            })
            .collect()
    }

    #[test]
    fn looks_back_three_sessions_and_keeps_older_evidence_separate() {
        for (events, grade, recent, total) in [
            ("bxsbxx", "hold", 2, 3),
            ("bsbsbsbxx", "clear", 0, 2),
            ("bsbsb", "clear", 0, 0),
            ("rbpbsb", "review", 1, 1),
            ("rbrbb", "hold", 2, 2),
            ("rb", "review", 1, 1),
            ("bpbsb", "unknown", 0, 0),
            ("bssbsb", "clear", 0, 0),
        ] {
            let events = log(events);
            let r = assess(
                &telemetry(),
                Some(&PowerStatus::default()),
                Some(&[]),
                Some(&events),
            );
            assert_eq!(r.workload, grade);
            assert_eq!(r.unclean_recent, Some(recent));
            assert_eq!(r.unclean_total, Some(total));
        }
    }

    #[test]
    fn coverage_distinguishes_missing_and_inapplicable() {
        let mut p = telemetry();
        for (present, pack, rate) in [
            (None, "unavailable", "unavailable"),
            (Some(false), "absent", "not_applicable"),
            (Some(true), "available", "unavailable"),
        ] {
            p.battery_present = present;
            let row = assess(&p, None, None, None);
            let rows = coverage_rows(&row, &[], "test/demo");
            let state = |name| {
                rows.iter()
                    .find(|x| x.capability == name)
                    .unwrap()
                    .state
                    .as_str()
            };
            assert_eq!((state("battery"), state("battery.rate")), (pack, rate));
            assert_eq!(state("thermal.cpu"), "unavailable");
        }
    }

    #[test]
    fn unavailable_is_distinct_from_idle() {
        let p = telemetry();
        let s = PowerStatus::default();
        let r = assess(&p, Some(&s), None, Some(&log("b")));
        assert_eq!(
            (&*r.sleep, &*r.wake, &*r.workload),
            ("unknown", "unknown", "unknown")
        );
        assert!(
            r.sleep_blocks.is_none() && r.unclean_recent.is_none() && r.wol_enabled_nics.is_none()
        );
        let r = assess(&p, Some(&s), Some(&[]), None);
        assert_eq!(r.sleep, "ready");
        assert_eq!(r.sleep_blocks, Some(0));
        assert!(r.history_records.is_none());
        let r = assess(&p, None, Some(&[]), Some(&log("bsbsb")));
        assert_eq!(r.workload, "unknown");
        assert!(r.reboot_required.is_none());
    }

    #[test]
    fn button_handlers_and_shutdown_locks_do_not_block_sleep() {
        let mut locks = Vec::new();
        for (scope, effect, expected) in [
            ("handle-lid-switch", "block", "ready"),
            ("shutdown", "delay", "ready"),
            ("sleep", "delay", "delayed"),
            ("idle_sleep", "request", "requested"),
            ("sleep", "block-weak", "review"),
            ("sleep", "block", "blocked"),
        ] {
            locks.push(PowerInhibitor::new(scope, effect, "private", "test"));
            let r = assess(
                &telemetry(),
                Some(&PowerStatus::default()),
                Some(&locks),
                None,
            );
            assert_eq!(r.sleep, expected);
            assert!(!serde_json::to_string(&r).unwrap().contains("private"));
        }
        let mut p = telemetry();
        p.suspend_available = Some(false);
        assert_eq!(assess(&p, None, Some(&locks), None).sleep, "unavailable");
    }

    #[test]
    fn pending_reboot_battery_and_scheduled_action_affect_workload() {
        let mut s = PowerStatus::default();
        let mut p = telemetry();
        p.source = Some("battery".into());
        let rows = log("bsbsb");
        assert_eq!(
            assess(&p, Some(&s), Some(&[]), Some(&rows)).workload,
            "review"
        );
        p.battery_percent = Some(5.0);
        assert_eq!(assess(&p, Some(&s), None, Some(&rows)).workload, "hold");
        p.source = None;
        s.reboot_required = true;
        assert_eq!(
            assess(&p, Some(&s), Some(&[]), Some(&rows)).workload,
            "review"
        );
        s.pending_action = Some(PendingPowerAction {
            action: "shutdown".into(),
            scheduled_at_ms: 1,
            executes_at_ms: 5001,
            delay_secs: 5,
            native_action: "private".into(),
        });
        let r = assess(&p, Some(&s), Some(&[]), Some(&rows));
        assert_eq!((&*r.sleep, &*r.workload), ("pending", "hold"));
        assert_eq!(r.pending_action_at_ms, Some(5001));
        assert_eq!(r.schedule_only_hold, Some(true));
        assert!(!r.workload_reason.contains("private"));
    }

    #[test]
    fn wol_requires_positive_evidence_and_omits_identifiers() {
        let nic = |capable, enabled| WolNicInfo {
            interface: "private".into(),
            mac: "private".into(),
            ipv4_broadcast: None,
            wol_capable: capable,
            wol_enabled: enabled,
            detail: None,
        };
        let mut status = PowerStatus::default();
        status.wol_nics.push(nic(Some(false), Some(false)));
        assert_eq!(wake(Some(&status)).0, "unsupported");
        status.wol_nics.push(nic(Some(true), Some(false)));
        assert_eq!(wake(Some(&status)).0, "disabled");
        status.wol_nics.push(nic(None, None));
        assert_eq!(wake(Some(&status)).0, "unknown");
        status.wol_nics.push(nic(Some(true), Some(true)));
        let r = assess(&telemetry(), Some(&status), None, None);
        assert_eq!(&r.wake, "configured");
        assert_eq!(r.wol_enabled_nics, Some(1));
        assert!(!serde_json::to_string(&r).unwrap().contains("private"));
    }

    #[test]
    fn typed_readiness_supports_linq_filter_and_projection() {
        use crate::{FixtureAdapter, S2Engine, S2Response};
        let engine = S2Engine::isolated(std::sync::Arc::new(FixtureAdapter));
        let S2Response::QueryResult{rows,..}=engine.execute_str("power.readiness where wake=configured select sleep,wake,workload,unclean_recent,reboot_required").unwrap() else {panic!()};
        assert_eq!(
            rows,
            vec![
                serde_json::json!({"sleep":"unknown","wake":"configured","workload":"review","unclean_recent":null,"reboot_required":true})
            ]
        );
    }
}
