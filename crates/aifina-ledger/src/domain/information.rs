//! Register facts and accruals.
use aifina_core::{
    BusinessDate, Money, PrefixedUlid, ProblemDetails, domain::temporal::ValidInterval,
};
use serde::Deserialize;

/// Canonical RFC 8785 JCS payload for a bitemporal information-register fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalFactJson {
    canonical_jcs: String,
}
impl CanonicalFactJson {
    /// Borrow the canonical RFC 8785 JSON representation.
    #[must_use]
    pub fn as_jcs(&self) -> &str {
        &self.canonical_jcs
    }
}
impl<'de> Deserialize<'de> for CanonicalFactJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = serde_json::Value::deserialize(deserializer)?;
        let canonical_jcs =
            aifina_core::canonicalize_jcs_string(&raw).map_err(serde::de::Error::custom)?;
        Ok(Self { canonical_jcs })
    }
}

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
    /// Canonical JCS information content.
    pub value: CanonicalFactJson,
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
    /// Effective days in thousandths (may be negative on displacement storno-deltas).
    pub effective_days_milli: i64,
    /// Accrued amount in its original currency.
    pub amount: Money,
}
impl Accrual {
    /// Validate action/base intervals and non-negative days on primary entries.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if self.action_end < self.action_start
            || self.base_end < self.base_start
            || (self.displaces_entry_id.is_none() && self.effective_days_milli < 0)
        {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid accrual interval or effective days",
            ));
        }
        Ok(())
    }
}
