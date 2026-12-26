//! Normalized query projections. Inventory and scalar reads share these conversions.
use linqr::prelude::*;
use s2_spec::{AudioDeviceRecord, BatteryReading, PowerTelemetry};
use serde::Serialize;

#[derive(Debug, Queryable, Serialize, Default)]
pub(crate) struct Battery {
    pub id: Option<String>,
    pub support_basis: String,
    pub support_confidence: String,
    pub firmware_nodes: Option<u64>,
    pub bound_drivers: Option<u64>,
    pub supported: Option<bool>,
    pub present: Option<bool>,
    pub count: Option<u64>,
    pub state: Option<String>,
    pub charge: Option<f64>,
    pub capacity: Option<f64>,
    pub design_capacity: Option<f64>,
    pub energy: Option<f64>,
    pub health: Option<f64>,
    pub draw: Option<f64>,
    pub voltage: Option<f64>,
    pub temperature: Option<f64>,
    pub cycles: Option<u64>,
    pub runtime: Option<u64>,
    pub time_to_full: Option<u64>,
    pub critical: Option<bool>,
    pub backend: String,
}
fn draw(watts: Option<f64>, state: Option<&str>) -> Option<f64> {
    match state {
        Some("charging") => Some(-watts?.abs()),
        Some("discharging") => Some(watts?.abs()),
        _ => None,
    }
}
fn seconds(minutes: Option<u64>) -> Option<u64> {
    minutes?.checked_mul(60)
}
impl Battery {
    pub fn pack(p: &BatteryReading) -> Self {
        Self {
            id: Some(p.id.clone()),
            support_basis: "pack_observed".into(),
            support_confidence: "high".into(),
            firmware_nodes: None,
            bound_drivers: None,
            supported: Some(true),
            present: Some(true),
            state: p.state.clone(),
            charge: p.percent,
            capacity: p.full_wh,
            design_capacity: p.design_wh,
            energy: p.energy_wh,
            health: p.health_percent,
            draw: draw(p.watts, p.state.as_deref()),
            voltage: p.voltage_v,
            temperature: p.temperature_c,
            cycles: p.cycle_count,
            runtime: seconds(p.time_remaining_minutes),
            time_to_full: seconds(p.time_to_full_minutes),
            critical: p.critical,
            backend: p.backend.clone(),
            count: None,
        }
    }
    pub fn summary(t: &PowerTelemetry, rows: Option<&[BatteryReading]>) -> Self {
        let complete = rows.filter(|r| t.battery_count == Some(r.len() as u64));
        let one = complete.and_then(|r| if let [one] = r { Some(one) } else { None });
        let mut state = t.battery_state.clone();
        if let Some(r) = complete
            && r.iter().any(|p| p.state.as_deref() == Some("charging"))
            && r.iter().any(|p| p.state.as_deref() == Some("discharging"))
        {
            state = Some("mixed".into());
        }
        Self {
            id: None,
            support_basis: t.support_basis().into(),
            support_confidence: t.support_confidence().into(),
            firmware_nodes: t.battery_firmware_nodes,
            bound_drivers: t.battery_bound_drivers,
            supported: t
                .battery_supported
                .or_else(|| t.battery_present.filter(|p| *p)),
            present: t.battery_present,
            count: t.battery_count,
            charge: t.battery_percent,
            capacity: t.full_wh,
            design_capacity: t.design_wh,
            energy: t.energy_wh,
            health: t.battery_health_percent,
            draw: draw(t.battery_watts, state.as_deref()),
            voltage: one.and_then(|p| p.voltage_v),
            temperature: complete
                .and_then(|r| {
                    r.iter()
                        .map(|p| p.temperature_c)
                        .collect::<Option<Vec<_>>>()
                })
                .and_then(|r| r.into_iter().reduce(f64::max)),
            cycles: one.and_then(|p| p.cycle_count),
            runtime: (state.as_deref() != Some("mixed"))
                .then(|| seconds(t.time_remaining_minutes))
                .flatten(),
            time_to_full: (state.as_deref() != Some("mixed"))
                .then(|| seconds(t.time_to_full_minutes))
                .flatten(),
            critical: t.battery_critical,
            backend: t.backend.clone(),
            state,
        }
    }
}

#[derive(Debug, Queryable, Serialize)]
pub(crate) struct Endpoint {
    pub supported: Option<bool>,
    pub present: bool,
    pub available: bool,
    pub active: Option<bool>,
    pub count: u64,
    pub default: Option<String>,
    pub volume: Option<f64>,
    pub muted: Option<bool>,
}
impl Endpoint {
    pub fn summary(rows: &[AudioDeviceRecord]) -> Self {
        let mut selected = rows.iter().filter(|r| r.is_default);
        let mut d = selected.next();
        if selected.next().is_some() {
            d = None;
        }
        Self {
            supported: (!rows.is_empty()).then_some(true),
            present: !rows.is_empty(),
            available: rows.iter().any(|r| r.connected),
            active: None,
            count: rows.len() as u64,
            default: d.map(|r| r.id.clone()),
            volume: d.map(|r| r.volume),
            muted: d.map(|r| r.muted),
        }
    }
}

#[derive(Debug, Queryable, Serialize)]
pub(crate) struct InventorySummary {
    pub count: u64,
}

#[derive(Debug, Queryable, Serialize)]
pub(crate) struct Cpu {
    pub brand: String,
    pub physical_cores: u32,
    pub logical_cpus: u32,
    pub usage: f64,
}

#[derive(Debug, Queryable, Serialize)]
pub(crate) struct External {
    pub online: Option<bool>,
}

#[derive(Debug, Queryable, Serialize)]
pub(crate) struct Sleep {
    pub available: Option<bool>,
    pub supported: bool,
    pub states: Option<String>,
}

#[derive(Debug, Queryable, Serialize)]
pub(crate) struct Hibernate {
    pub available: Option<bool>,
}

#[derive(Debug, Queryable, Serialize)]
pub(crate) struct Power {
    pub source: Option<String>,
    pub plan: Option<String>,
    pub governor: Option<String>,
    pub reboot_required: bool,
    pub battery: Battery,
    pub external: External,
    pub sleep: Sleep,
    pub hibernate: Hibernate,
}

pub(crate) fn source(t: &PowerTelemetry) -> Option<String> {
    if t.external_online == Some(true) && t.battery_state.as_deref() == Some("discharging") {
        Some("mixed".into())
    } else {
        t.source.clone()
    }
}

impl Power {
    pub fn new(
        t: &PowerTelemetry,
        packs: Option<&[BatteryReading]>,
        p: &s2_spec::PowerStatus,
    ) -> Self {
        Self {
            source: source(t),
            plan: t.plan.clone(),
            governor: t.governor.clone(),
            reboot_required: p.reboot_required,
            battery: Battery::summary(t, packs),
            external: External {
                online: t.external_online,
            },
            sleep: Sleep {
                available: t.suspend_available,
                supported: p.supports_suspend,
                states: t.sleep_states.clone(),
            },
            hibernate: Hibernate {
                available: t.hibernate_available,
            },
        }
    }
}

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
