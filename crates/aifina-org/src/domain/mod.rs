//! Organization directory and temporal identity primitives.
pub mod residency;
pub use crate::tenancy_hierarchy::{
    ExtIdentityAlias, ExtIdentityLink, RefDirection, compute_hierarchy_path,
    validate_non_overlapping_links,
};
use aifina_core::PrefixedUlid;
pub use residency::{EntityTimezone, OrgResidencyMetadata, PodReplicationPolicy, RegionPod};
use serde::Deserialize;
/// Input fields for a new subdivision.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NewDirection {
    /// Directory identity.
    pub id: PrefixedUlid,
    /// Optional existing parent.
    pub parent_id: Option<PrefixedUlid>,
    /// Display name.
    pub name: String,
    /// Optional branch code.
    pub kpp: Option<String>,
    /// Optional municipality/territory code.
    #[serde(alias = "oktmo")]
    pub territory_code: Option<String>,
}

/// Profit-and-loss or cash-flow classification.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Article {
    /// Stable catalog identity.
    pub id: PrefixedUlid,
    /// Display name.
    pub name: String,
    /// P&L, cash flow or balance classification.
    pub article_kind: String,
    /// Expense deductibility rule key.
    pub nu_deductible_mode: String,
    /// Visibility restricted to sensitive-data readers.
    pub is_sensitive: bool,
}
impl Article {
    /// Check the closed classification vocabulary.
    pub fn validate(&self) -> Result<(), aifina_core::ProblemDetails> {
        if self.name.trim().is_empty()
            || self.id.prefix() != "art"
            || !matches!(
                self.article_kind.as_str(),
                "PNL_REV" | "PNL_EXP" | "CF_OP" | "CF_INV" | "CF_FIN" | "BALANCE_OTHER"
            )
            || !matches!(
                self.nu_deductible_mode.as_str(),
                "DEDUCTIBLE_100"
                    | "NORMATIVE_4PCT_FOT"
                    | "NORMATIVE_1PCT_REV"
                    | "NON_DEDUCTIBLE_270"
            )
        {
            return Err(aifina_core::ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid article classification",
            ));
        }
        Ok(())
    }
}
