use linqr::prelude::*;
use serde::Serialize;
#[derive(Debug, Queryable, Serialize)]
pub struct Cpu {
    pub brand: String,
    pub physical_cores: u32,
    pub logical_cpus: u32,
    pub usage: f64,
}
