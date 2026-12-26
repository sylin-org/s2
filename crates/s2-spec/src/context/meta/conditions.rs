//! Portable interpretations of observations. No platform probes live here.
use crate::{MemoryMedium, MemoryPool, PressureLevel};
use linqr::prelude::*;
use serde::{Deserialize, Serialize};

/// Stable identity across adapters. Evidence describes this sample only.
/// Omit a changing timestamp from the diff key and payload of unchanged observations.
#[derive(Queryable, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    pub id: String,
    pub domain: String,
    pub condition: String,
    pub state: String,
    pub severity: String,
    pub confidence: String,
    pub evidence: String,
    pub source: String,
    pub limitations: Option<String>,
}

impl Condition {
    pub fn new(
        id: &str,
        state: &str,
        severity: &str,
        confidence: &str,
        evidence: impl Into<String>,
        source: &str,
    ) -> Self {
        let (domain, condition) = id.split_once('.').unwrap_or((id, id));
        Self {
            id: id.into(),
            domain: domain.into(),
            condition: condition.into(),
            state: state.into(),
            severity: severity.into(),
            confidence: confidence.into(),
            evidence: evidence.into(),
            source: source.into(),
            limitations: None,
        }
    }
    pub fn limited(mut self, reason: &str) -> Self {
        self.limitations = Some(reason.into());
        self
    }
    pub fn unknown(id: &str, reason: &str, source: &str) -> Self {
        Self::new(id, "unknown", "unknown", "low", reason, source)
    }
}

/// Battery flow matters even if a charger is attached.
pub fn draining(source: Option<&str>, state: Option<&str>) -> bool {
    source == Some("battery") || state == Some("discharging")
}

pub fn measured_dram(pool: &MemoryPool) -> bool {
    pool.medium == MemoryMedium::dram
        && pool.available_measured
        && pool.total_mb > 0
        && pool.available_mb <= pool.total_mb
}

pub fn memory_pressure(pool: Option<&MemoryPool>) -> Condition {
    let Some(p) = pool.filter(|p| measured_dram(p)) else {
        return Condition::unknown(
            "memory.pressure",
            "No usable DRAM headroom measurement.",
            "memory",
        );
    };
    let (state, severity) = match p.pressure {
        PressureLevel::ok => ("normal", "info"),
        PressureLevel::elevated => ("elevated", "warning"),
        PressureLevel::high => ("high", "warning"),
        PressureLevel::critical => ("critical", "critical"),
    };
    Condition::new(
        "memory.pressure",
        state,
        severity,
        "high",
        format!("{} of {} MiB available.", p.available_mb, p.total_mb),
        "memory",
    )
    .limited("Based on available DRAM at sampling time. Paging activity is not measured here.")
}

pub fn graphics_memory(pools: &[MemoryPool]) -> Condition {
    let Some(p) = pools
        .iter()
        .filter(|p| p.medium == MemoryMedium::vram && p.total_mb > 0)
        .max_by_key(|p| p.total_mb)
    else {
        return if pools
            .iter()
            .any(|p| p.medium == MemoryMedium::shared_gpu && p.total_mb > 0)
        {
            Condition::new(
                "graphics.memory",
                "shared",
                "info",
                "medium",
                "A shared GPU memory pool is visible.",
                "memory",
            )
            .limited("Dedicated memory and acceleration are unconfirmed.")
        } else {
            Condition::unknown(
                "graphics.memory",
                "No graphics memory pool reported. This does not establish GPU absence.",
                "memory",
            )
        };
    };
    let measured = p.available_measured && p.available_mb <= p.total_mb;
    let evidence = if measured {
        format!(
            "{} of {} MiB available on the largest VRAM pool.",
            p.available_mb, p.total_mb
        )
    } else {
        format!(
            "Largest VRAM pool is {} MiB. Free space is unmeasured.",
            p.total_mb
        )
    };
    Condition::new(
        "graphics.memory",
        if measured {
            "measured"
        } else {
            "capacity_only"
        },
        "info",
        if measured { "high" } else { "medium" },
        evidence,
        "memory",
    )
    .limited("VRAM alone does not establish codec or compute support.")
}

/// Pick the strongest relevant signal, then the closest paired limit.
/// Inputs can be live sensor samples or a verified readiness projection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThermalPressure {
    pub component: String,
    pub state: String,
    pub temperature_c: f64,
    pub headroom_c: Option<f64>,
}

impl ThermalPressure {
    pub fn dominant<'a>(
        signals: impl IntoIterator<Item = (&'a str, &'a str, f64, Option<f64>)>,
    ) -> Option<Self> {
        signals
            .into_iter()
            .filter_map(|(component, state, temp, headroom)| {
                let severity = match state {
                    "critical" => 5,
                    "throttled" => 4,
                    "warm" => 3,
                    "normal" => 2,
                    "observed" => 1,
                    _ => return None,
                };
                Some((severity, component, state, temp, headroom))
            })
            .max_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| match (a.4, b.4) {
                        (Some(x), Some(y)) => y.total_cmp(&x),
                        _ => a.4.is_some().cmp(&b.4.is_some()),
                    })
                    .then_with(|| a.3.total_cmp(&b.3))
            })
            .map(|(_, component, state, temperature_c, headroom_c)| Self {
                component: component.into(),
                state: state.into(),
                temperature_c,
                headroom_c,
            })
    }

    pub fn condition(sample: Option<&Self>) -> Condition {
        let Some(t) = sample else {
            return Condition::unknown(
                "thermal.pressure",
                "No usable compute or firmware temperature.",
                "power.thermal",
            );
        };
        let (state, severity, confidence) = match t.state.as_str() {
            "critical" | "throttled" => (t.state.as_str(), "critical", "high"),
            "warm" => ("warm", "warning", "high"),
            "normal" => ("normal", "info", "high"),
            _ => ("unknown", "unknown", "low"),
        };
        let margin = t
            .headroom_c
            .map(|m| format!(" with {m:.1} °C to the first reported limit"))
            .unwrap_or_default();
        let evidence = format!(
            "{} at {:.1} °C{margin}.",
            t.component.to_uppercase(),
            t.temperature_c
        );
        Condition::new(
            "thermal.pressure",
            state,
            severity,
            confidence,
            evidence,
            "power.thermal",
        )
        .limited(if state == "unknown" {
            "Temperature alone cannot establish thermal pressure."
        } else {
            "Only observed sensors are assessed. Sustained cooling is untested."
        })
    }
}
