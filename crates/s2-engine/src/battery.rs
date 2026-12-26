//! Shared unit-safe calculations for anonymous system battery records.
use s2_spec::{BatteryReading as Pack, PowerTelemetry};

pub fn percent(now: Option<f64>, full: Option<f64>) -> Option<f64> {
    let n = now?;
    let f = full.filter(|v| *v > 0.)?;
    (n >= 0. && n <= f).then(|| (n * 1000. / f).round() / 10.)
}
pub fn minutes(amount: Option<f64>, rate: Option<f64>) -> Option<u64> {
    let value = amount.filter(|v| *v >= 0.)? * 60. / rate.filter(|v| *v > 0.)?;
    (value.is_finite() && value < u64::MAX as f64).then_some(value.floor() as u64)
}

pub fn enrich(t: &mut PowerTelemetry, packs: &[Pack]) {
    if packs.is_empty() {
        return;
    }
    t.battery_supported = Some(true);
    t.battery_present = Some(true);
    t.battery_count = Some(packs.len() as u64);
    let sum = |f: fn(&Pack) -> Option<f64>| packs.iter().map(f).sum::<Option<f64>>();
    t.energy_wh = sum(|b| b.energy_wh);
    t.full_wh = sum(|b| b.full_wh);
    t.design_wh = sum(|b| b.design_wh);
    let any = |s: &str| packs.iter().any(|p| p.state.as_deref() == Some(s));
    let all = |s: &str| packs.iter().all(|p| p.state.as_deref() == Some(s));
    if any("discharging") {
        t.battery_state = Some("discharging".into());
        t.source.get_or_insert_with(|| "battery".into());
    } else if any("charging") {
        t.battery_state = Some("charging".into());
        t.source.get_or_insert_with(|| "external".into());
    } else if all("full") {
        t.battery_state = Some("full".into())
    }
    if packs.iter().any(|p| p.critical == Some(true)) {
        t.battery_critical = Some(true)
    } else if packs.iter().all(|p| p.critical == Some(false)) {
        t.battery_critical.get_or_insert(false);
    }
    if let [b] = packs {
        t.cycle_count = b.cycle_count;
        t.battery_percent = b.percent.or(t.battery_percent);
        t.battery_health_percent = b.health_percent;
        t.battery_state = b.state.clone().or(t.battery_state.take());
        t.battery_watts = b.watts.or(t.battery_watts);
        t.time_remaining_minutes = b.time_remaining_minutes.or(t.time_remaining_minutes);
        t.time_to_full_minutes = b.time_to_full_minutes.or(t.time_to_full_minutes);
    } else {
        // Never average percentages, mix mAh with Wh or sum independent runtimes.
        t.battery_percent = percent(t.energy_wh, t.full_wh).or(t.battery_percent);
        t.battery_health_percent = percent(t.full_wh, t.design_wh);
        if all("discharging") || all("charging") {
            t.battery_watts = sum(|p| p.watts);
            if all("discharging") {
                t.time_remaining_minutes = t
                    .time_remaining_minutes
                    .or_else(|| minutes(t.energy_wh, t.battery_watts))
            } else {
                t.time_to_full_minutes = minutes(
                    t.full_wh.zip(t.energy_wh).map(|(f, n)| f - n),
                    t.battery_watts,
                );
            }
        }
    }
    match t.battery_state.as_deref() {
        Some("charging") => t.time_remaining_minutes = None,
        Some("discharging") => t.time_to_full_minutes = None,
        _ => {}
    }
}

#[test]
fn weighted_energy_and_incomplete_packs() {
    let mut packs = [
        Pack {
            energy_wh: Some(10.),
            full_wh: Some(20.),
            design_wh: Some(25.),
            watts: Some(5.),
            state: Some("discharging".into()),
            ..Default::default()
        },
        Pack {
            energy_wh: Some(60.),
            full_wh: Some(80.),
            design_wh: Some(100.),
            watts: Some(15.),
            state: Some("discharging".into()),
            ..Default::default()
        },
    ];
    let mut t = PowerTelemetry::default();
    enrich(&mut t, &packs);
    assert_eq!(
        (
            t.battery_percent,
            t.battery_health_percent,
            t.time_remaining_minutes
        ),
        (Some(70.), Some(80.), Some(210))
    );
    packs[0].energy_wh = None;
    let mut t = PowerTelemetry::default();
    enrich(&mut t, &packs);
    assert_eq!((t.battery_percent, t.time_remaining_minutes), (None, None));
    assert_eq!(t.battery_count, Some(2));
}
