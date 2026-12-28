//! Host-independent restaurant shift and stock evidence (thin Layer-1 adapter emitting
//! `axioma-integrations` canonical facts).
pub mod kitchen;
pub mod shift;
#[cfg(test)]
mod smoke;

use erp_sdk_integrations::facts::FactTopic;

/// Canonical fact topic emitted for operational shift closures.
pub const CANONICAL_SHIFT_TOPIC: FactTopic = FactTopic::OperationalShiftClosed;
/// Canonical fact topic emitted for natural-quantity kitchen/warehouse consumption.
pub const CANONICAL_CONSUMPTION_TOPIC: FactTopic = FactTopic::InventoryConsumptionCommitted;

use crate::sibling::deal::invalid;
use aifina_core::{ProblemDetails, scan_json_strict};
use serde::de::DeserializeOwned;
use serde_json::Value;

fn decode<T: DeserializeOwned>(v: &Value) -> Result<T, ProblemDetails> {
    T::deserialize(v).map_err(invalid)
}
fn envelope(raw: &[u8], schema: &str) -> Result<Value, ProblemDetails> {
    scan_json_strict(raw).map_err(invalid)?;
    let v: Value = serde_json::from_slice(raw).map_err(invalid)?;
    if v["schema"] != schema {
        return Err(invalid("unexpected restaurant event schema"));
    }
    Ok(v)
}
