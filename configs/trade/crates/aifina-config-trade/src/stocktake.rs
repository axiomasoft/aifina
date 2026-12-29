//! Commission membership and segregation of duties at count approval (pure over `aifina-sdk`).

use aifina_core::{AccountId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Open a stocktake snapshot for a position and commission mandate.
pub const OPEN: &str = "inventory.stocktake.open";
/// Count and attest a warehouse position.
pub const RECORD: &str = "inventory.stocktake.record";
/// Return a recorded stocktake count for revision with an explicit reason.
pub const RETURN: &str = "inventory.stocktake.return";
/// Close an approved count.
pub const APPROVE: &str = "inventory.stocktake.approve_writeoff";
/// Full stocktake snapshot for cross-party reconciliation.
pub const GET: &str = "inventory.stocktake.get";
/// Paginated queue of stocktakes within the organization.
pub const LIST: &str = "inventory.stocktake.list";

/// Immutable commission mandate including the valuation pool for a write-off.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mandate {
    /// Distinct memberships, all of whom must attest the same count.
    pub members: BTreeSet<PrefixedUlid>,
    /// Inventory account for the shortage.
    pub account_id: AccountId,
    /// Pool valuation method.
    pub method: String,
}

/// Pure SoD-07 guard ensuring the approver is distinct from every recording actor.
pub fn enforce_count_sod(
    approver_actor_id: &str,
    recorder_actor_ids: &[String],
) -> Result<(), ProblemDetails> {
    for recorder in recorder_actor_ids {
        aifina_sdk::aifina_sdk_inventory::enforce_stocktake_sod(recorder, approver_actor_id)?;
    }
    Ok(())
}
