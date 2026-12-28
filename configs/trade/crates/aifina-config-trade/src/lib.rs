//! Accounting and approval policy for trade inventory.
#![forbid(unsafe_code)]
pub mod gs1;
pub mod marking;
pub mod procurement;
pub mod sdk_module;
pub mod stocktake;
pub mod unbilled;

use aifina_core::{Money, QtyMicro, RationalRate, RoundingMode, apply_rational_rate};
use serde::Deserialize;

/// Organization settings stored under the inventory key.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TradePolicy {
    /// Estimate per physical unit authorizing valued shorts.
    pub short_unit_cost: Option<Money>,
    /// Receive goods against the order before the invoice.
    pub order_based: bool,
    /// Capitalize input tax for a non-deductible acquisition.
    pub capitalize_input_tax: bool,
}
impl TradePolicy {
    /// Estimated cost of the missing portion only.
    pub fn estimate(&self, qty: QtyMicro) -> Option<Money> {
        let price = self.short_unit_cost?;
        let rate = RationalRate::new(qty.0, QtyMicro::SCALE).ok()?;
        let minor = apply_rational_rate(price.minor, rate, RoundingMode::HalfUp).ok()?;
        Money::new(minor, price.currency).ok()
    }
}

/// Optional Enterprise slots visible in this configuration for the active organization.
pub fn optional_capabilities(active: &[&str]) -> impl Iterator<Item = &'static str> {
    ["ent:project@1.0", "ent:reserve@1.0"]
        .into_iter()
        .filter(move |key| active.contains(key))
}
