//! Read-only, on-demand observations. Optional fields are unknown when absent.
use linqr::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Queryable, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PowerCoverage {
    pub os: String,
    pub capability: String,
    pub state: String,
    pub backend: Option<String>,
    pub reason: String,
}

#[derive(Queryable, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PowerTelemetry {
    #[serde(default)]
    pub battery_supported: Option<bool>,
    /// Passive firmware topology. Zero and an inaccessible directory are different.
    #[serde(default)]
    pub battery_firmware_nodes: Option<u64>,
    #[serde(default)]
    pub battery_bound_drivers: Option<u64>,
    #[serde(default)]
    pub external_online: Option<bool>,
    pub source: Option<String>,
    pub plan: Option<String>,
    pub governor: Option<String>,
    pub sleep_states: Option<String>,
    pub suspend_available: Option<bool>,
    pub hibernate_available: Option<bool>,
    pub battery_present: Option<bool>,
    pub battery_count: Option<u64>,
    pub battery_state: Option<String>,
    pub battery_percent: Option<f64>,
    pub battery_health_percent: Option<f64>,
    pub time_remaining_minutes: Option<u64>,
    pub time_to_full_minutes: Option<u64>,
    pub battery_watts: Option<f64>,
    pub energy_wh: Option<f64>,
    pub full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub cycle_count: Option<u64>,
    pub battery_critical: Option<bool>,
    pub backend: String,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticReading {
    pub category: String,
    pub device: String,
    pub metric: String,
    pub value: Option<f64>,
    pub unit: String,
    pub state: Option<String>,
    pub source: String,
}

impl DiagnosticReading {
    pub fn reading(
        category: &str,
        device: &str,
        metric: &str,
        value: f64,
        unit: &str,
        source: &str,
    ) -> Self {
        Self {
            category: category.into(),
            device: device.into(),
            metric: metric.into(),
            value: Some(value),
            unit: unit.into(),
            state: None,
            source: source.into(),
        }
    }
    pub fn status(category: &str, device: &str, metric: &str, state: &str, source: &str) -> Self {
        Self {
            category: category.into(),
            device: device.into(),
            metric: metric.into(),
            value: None,
            unit: String::new(),
            state: Some(state.into()),
            source: source.into(),
        }
    }
}

/// A single OS request. Free-form reasons, paths, user IDs and PIDs stay local.
#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerInhibitor {
    pub scope: String,
    pub effect: String,
    pub holder: String,
    pub source: String,
}

impl PowerInhibitor {
    pub fn new(scope: &str, effect: &str, holder: &str, source: &str) -> Self {
        Self {
            scope: scope.into(),
            effect: effect.into(),
            holder: holder.into(),
            source: source.into(),
        }
    }
}

/// One OS evidence record, not a diagnosis or a uniquely identified incident.
#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerEvent {
    pub event: String,
    pub at_utc: String,
    pub evidence: String,
    pub source: String,
}

impl PowerEvent {
    pub fn new(event: &str, at_utc: &str, evidence: &str, source: &str) -> Self {
        Self {
            event: event.into(),
            at_utc: at_utc.into(),
            evidence: evidence.into(),
            source: source.into(),
        }
    }
}

/// One advisory row for the current machine. Missing evidence is never a zero.
#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerReadiness {
    #[serde(default)]
    pub continuity: Option<String>,
    #[serde(default)]
    pub supply: Option<String>,
    #[serde(default)]
    pub reserve: Option<String>,
    #[serde(default)]
    pub workload_conditions: Option<String>,
    pub cpu_thermal: Option<String>,
    pub cpu_temperature_c: Option<f64>,
    pub cpu_headroom_c: Option<f64>,
    pub gpu_thermal: Option<String>,
    pub gpu_temperature_c: Option<f64>,
    pub gpu_headroom_c: Option<f64>,
    pub zone_thermal: Option<String>,
    pub zone_temperature_c: Option<f64>,
    pub zone_headroom_c: Option<f64>,
    pub battery_count: Option<u64>,
    pub battery_health_percent: Option<f64>,
    pub battery_watts: Option<f64>,
    pub battery_critical: Option<bool>,
    pub time_to_full_minutes: Option<u64>,
    pub energy_wh: Option<f64>,
    pub full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub cycle_count: Option<u64>,
    pub sleep: String,
    pub sleep_reason: String,
    pub wake: String,
    pub wake_reason: String,
    pub workload: String,
    pub workload_reason: String,
    pub suspend_available: Option<bool>,
    pub hibernate_available: Option<bool>,
    pub sleep_blocks: Option<u64>,
    pub sleep_delays: Option<u64>,
    pub idle_requests: Option<u64>,
    pub wol_enabled_nics: Option<u64>,
    pub reboot_required: Option<bool>,
    pub pending_action: Option<String>,
    pub pending_action_at_ms: Option<u64>,
    /// Explicitly established by the source, never inferred from a human-readable reason.
    pub schedule_only_hold: Option<bool>,
    pub battery_present: Option<bool>,
    pub battery_state: Option<String>,
    pub source: Option<String>,
    pub battery_percent: Option<f64>,
    pub time_remaining_minutes: Option<u64>,
    pub sessions_checked: Option<u64>,
    pub unclean_recent: Option<u64>,
    pub unclean_total: Option<u64>,
    pub history_records: Option<u64>,
    pub observed_at_ms: u64,
}

/// Anonymous system battery slot. Energy and charge are not interchangeable.
#[derive(Queryable, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BatteryReading {
    pub id: String,
    pub backend: String,
    pub state: Option<String>,
    pub percent: Option<f64>,
    pub health_percent: Option<f64>,
    pub energy_wh: Option<f64>,
    pub full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub voltage_v: Option<f64>,
    pub watts: Option<f64>,
    pub cycle_count: Option<u64>,
    pub temperature_c: Option<f64>,
    pub time_remaining_minutes: Option<u64>,
    pub time_to_full_minutes: Option<u64>,
    pub critical: Option<bool>,
}

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThermalReading {
    pub component: String,
    pub sensor: String,
    pub backend: String,
    pub temperature_c: f64,
    pub warning_c: Option<f64>,
    pub critical_c: Option<f64>,
    pub headroom_c: Option<f64>,
    pub throttled: Option<bool>,
    pub state: String,
}

impl ThermalReading {
    /// Headroom is relative to this sensor's first reported upper limit.
    pub fn sample(
        component: &str,
        sensor: &str,
        backend: &str,
        temperature_c: f64,
        warning: Option<f64>,
        critical: Option<f64>,
        throttled: Option<bool>,
    ) -> Option<Self> {
        if !(0.0..=200.0).contains(&temperature_c) || temperature_c == 0.0 {
            return None;
        }
        let valid = |v: &f64| (1.0..=200.0).contains(v);
        let critical_c = critical.filter(valid);
        let warning_c = warning
            .filter(valid)
            .filter(|w| critical_c.is_none_or(|c| *w <= c));
        let headroom_c = warning_c
            .or(critical_c)
            .map(|c| ((c - temperature_c) * 100.0).round() / 100.0);
        let state = if throttled == Some(true) {
            "throttled"
        } else if critical_c.is_some_and(|c| temperature_c >= c) {
            "critical"
        } else if headroom_c.is_some_and(|v| v <= 10.0) {
            "warm"
        } else if headroom_c.is_some() {
            "normal"
        } else {
            "observed"
        };
        Some(Self {
            component: component.into(),
            sensor: sensor.into(),
            backend: backend.into(),
            temperature_c,
            warning_c,
            critical_c,
            headroom_c,
            throttled,
            state: state.into(),
        })
    }
}

/// A previous signal is never a current fact. Store only controlled states,
/// never payloads, hardware identifiers, raw log messages or user-supplied keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoricalSignal {
    pub state: String,
    pub source: String,
    pub observed_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityGap {
    pub code: String,
    pub explanation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<Box<CapabilityGap>>,
    pub basis: String,
    pub source: String,
    pub confidence: String,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_known: Option<HistoricalSignal>,
}

impl PowerTelemetry {
    pub fn support_basis(&self) -> &'static str {
        if self.battery_present == Some(true) {
            "pack_observed"
        } else if self.battery_bound_drivers.is_some_and(|n| n > 0) {
            "driver_bound"
        } else if self.battery_supported == Some(true) {
            "os_reported"
        } else if self.battery_supported == Some(false) {
            "unsupported"
        } else if self.battery_firmware_nodes.is_some_and(|n| n > 0) {
            "firmware_only"
        } else {
            "unknown"
        }
    }

    pub fn support_confidence(&self) -> &'static str {
        match self.support_basis() {
            "pack_observed" | "unsupported" => "high",
            "driver_bound" | "os_reported" => "medium",
            "firmware_only" => "low",
            _ => "unknown",
        }
    }
}
