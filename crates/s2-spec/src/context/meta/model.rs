use crate::PressureLevel;
use linqr::prelude::*;
use serde::{Deserialize, Serialize};
// ============================================================================
// 7. SIGNALS & METRICS (Archetype: Signals & Streams)
// ============================================================================

#[derive(Queryable, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    pub id: String,
    pub subsystem: String,
    /// Normalized saturation/utilization ratio (`0.0..=1.0`) — no two-turn counter math required.
    pub utilization_ratio: f64,
    pub pressure: PressureLevel,
    pub current_value: f64,
    pub capacity_value: f64,
    pub unit: String,
    pub detail: String,
}

impl MetricSample {
    pub fn new(
        id: impl Into<String>,
        subsystem: impl Into<String>,
        utilization_ratio: f64,
        current_value: f64,
        capacity_value: f64,
        unit: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        let clamped = utilization_ratio.clamp(0.0, 1.0);
        let rounded = (clamped * 10_000.0).round() / 10_000.0;
        Self {
            id: id.into(),
            subsystem: subsystem.into(),
            utilization_ratio: rounded,
            pressure: PressureLevel::from_ratio(rounded),
            current_value,
            capacity_value,
            unit: unit.into(),
            detail: detail.into(),
        }
    }
}
