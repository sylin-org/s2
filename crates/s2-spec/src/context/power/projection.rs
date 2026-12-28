use super::*;
use linqr::prelude::*;
use serde::Serialize;
#[derive(Clone, PartialEq, Debug, Queryable, Serialize, Default)]
pub struct Battery {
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

#[derive(Clone, PartialEq, Debug, Queryable, Serialize)]
pub struct External {
    pub online: Option<bool>,
}

#[derive(Clone, PartialEq, Debug, Queryable, Serialize)]
pub struct Sleep {
    pub available: Option<bool>,
    pub supported: bool,
    pub states: Option<String>,
}

#[derive(Clone, PartialEq, Debug, Queryable, Serialize)]
pub struct Hibernate {
    pub available: Option<bool>,
}

#[derive(Clone, PartialEq, Debug, Queryable, Serialize)]
pub struct Power {
    pub backend: String,
    pub source: Option<String>,
    pub plan: Option<String>,
    pub governor: Option<String>,
    pub reboot_required: bool,
    pub battery: Battery,
    pub external: External,
    pub sleep: Sleep,
    pub hibernate: Hibernate,
}

pub fn source(t: &PowerTelemetry) -> Option<String> {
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
        p: &crate::PowerStatus,
    ) -> Self {
        Self {
            backend: t.backend.clone(),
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
