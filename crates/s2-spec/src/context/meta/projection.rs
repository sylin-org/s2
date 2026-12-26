use linqr::prelude::*;
use serde::Serialize;
#[derive(Debug, Queryable, Serialize)]
pub struct InventorySummary {
    pub count: u64,
}
