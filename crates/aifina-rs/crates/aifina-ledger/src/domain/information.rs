//! Register facts and accruals.
use aifina_core::{BusinessDate, Money, PrefixedUlid, domain::temporal::ValidInterval};
use serde::Deserialize;
use serde_json::Value;
/// Immutable information-register fact.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct InformationVersion {
    /// Register resource.
    pub resource_id: PrefixedUlid,
    /// New fact identity.
    pub id: PrefixedUlid,
    /// Expected current identity.
    pub previous: Option<PrefixedUlid>,
    /// Effective interval.
    pub valid: ValidInterval,
    /// Information content.
    pub value: Value,
}
/// Posted calculation-register fact.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Accrual {
    /// Entry identity.
    pub id: PrefixedUlid,
    /// Month in which the accrual is registered.
    pub registration_period: BusinessDate,
    /// First action date.
    pub action_start: BusinessDate,
    /// Last action date.
    pub action_end: BusinessDate,
    /// First base date.
    pub base_start: BusinessDate,
    /// Last base date.
    pub base_end: BusinessDate,
    /// Prior fact displaced by this entry.
    pub displaces_entry_id: Option<PrefixedUlid>,
    /// Effective days in thousandths.
    pub effective_days_milli: i64,
    /// Accrued amount in its original currency.
    pub amount: Money,
}
