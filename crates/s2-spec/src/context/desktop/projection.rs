use super::*;
use linqr::prelude::*;
use serde::Serialize;
#[derive(Debug, Queryable, Serialize)]
pub struct Endpoint {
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
