//! Core holding consolidation primitives, elimination target guards, and account roles.

pub mod elimination_engine;
pub mod mirror_and_icmr;
#[cfg(test)]
mod tests;
pub mod urp_shadow;

use std::collections::BTreeMap;

use aifina_core::{OrgId, ProblemDetails, RationalRate, RoundingMode};
use aifina_org::tenancy_hierarchy::OrgKind;
use aifina_sdk::aifina_sdk_accounting::domain::{coa::BookScope, journal::ReconBridgeCode};
use serde::{Deserialize, Serialize};

/// RFC 9457 error code when an elimination write targets a statutory book or real legal entity.
pub const ERR_RSBU_WRITE_FORBIDDEN: &str = "aifina.holding.rsbu_write_forbidden";
/// RFC 9457 error code when unresolved intercompany mismatches block consolidated hard close.
pub const ERR_UNRESOLVED_ICMR_DIFF: &str = "aifina.holding.unresolved_icmr_diff";
/// RFC 9457 error code for invalid holding consolidation inputs.
pub const ERR_HOLDING_INVALID: &str = "aifina.holding.invalid_input";

/// Space-separated jurisdiction-neutral account role keys required by [`HoldingAccountMap`].
pub const REQUIRED_ACCOUNT_ROLES: &str = "revenue_elim cogs_elim receivable_elim payable_elim \
    advance_received_elim advance_paid_elim non_recoverable_tax_expense inventory_urp_own \
    inventory_urp_in_transit inventory_impairment_adj fa_cost_urp fa_depr_urp cash_in_transit \
    goods_in_transit off_balance_goods_transit fx_cutoff_diff loan_receivable_elim \
    loan_payable_elim interest_income_elim interest_expense_elim lease_rou_elim lease_depr_elim \
    lease_liability_elim lease_equity_adj cta_reserve dividend_income_elim dividend_equity_elim \
    nci_pnl nci_equity";

/// Builds a canonical RFC 9457 [`ProblemDetails`] with status and actionable hint.
#[must_use]
pub fn holding_problem(
    status: u16,
    code: &str,
    detail: impl Into<String>,
    hint: &'static str,
) -> ProblemDetails {
    ProblemDetails::from_code(code, detail)
        .with_status(status)
        .with_hint(hint)
}

pub(crate) fn bad_input(detail: impl Into<String>) -> ProblemDetails {
    holding_problem(422, ERR_HOLDING_INVALID, detail, "Check holding inputs.")
}

/// Validated write target enforcing statutory book immutability (`INV-CONSOL-RSBU-IMMUTABLE`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EliminationTarget {
    org_id: OrgId,
    book_scope: BookScope,
    recon_bridge_code: ReconBridgeCode,
}

impl EliminationTarget {
    /// Accepts strictly `VirtualElimination` + `MgmtElim` + `IntercompanyElimination`.
    pub fn new(
        org_id: OrgId,
        org_kind: OrgKind,
        book_scope: BookScope,
        recon_bridge_code: ReconBridgeCode,
    ) -> Result<Self, ProblemDetails> {
        let valid = org_kind == OrgKind::VirtualElimination
            && book_scope == BookScope::MgmtElim
            && recon_bridge_code == ReconBridgeCode::IntercompanyElimination
            && recon_bridge_code.books() == [BookScope::MgmtElim];
        if !valid {
            let msg = format!("{}/{}", org_kind.as_sql_str(), book_scope.as_str());
            return Err(holding_problem(
                403,
                ERR_RSBU_WRITE_FORBIDDEN,
                format!("forbidden target `{msg}`"),
                "Route eliminations solely to VIRTUAL_ELIMINATION + MGMT_ELIM.",
            ));
        }
        Ok(Self {
            org_id,
            book_scope,
            recon_bridge_code,
        })
    }

    /// Virtual elimination organization identifier.
    #[must_use]
    pub const fn org_id(&self) -> &OrgId {
        &self.org_id
    }
    /// Verified book scope (`BookScope::MgmtElim`).
    #[must_use]
    pub const fn book_scope(&self) -> BookScope {
        self.book_scope
    }
    /// Verified reconciliation bridge code.
    #[must_use]
    pub const fn recon_bridge_code(&self) -> ReconBridgeCode {
        self.recon_bridge_code
    }
}

/// Five canonical intercompany elimination classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VgoClass {
    /// Class 1: turnover, AR/AP, advances, and non-recoverable indirect tax.
    TurnoverAndTax,
    /// Class 2: inventory URP, NRV reserve alignment, and fixed-asset URP.
    InventoryAndFixedAssetUrp,
    /// Class 3: intercompany loans, interest, and cash-flow exclusions.
    LoansAndInterest,
    /// Class 4: intercompany lease ROU/liability unwinding.
    IntercompanyLease,
    /// Class 5: currency translation (CTA), dividends, and NCI attribution.
    TranslationDividendsAndNci,
}

/// Indirect tax credit regime of the buying group member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxCreditMode {
    /// Buyer deducts 100% of input indirect tax.
    FullCredit,
    /// Buyer capitalizes non-recoverable indirect tax into cost.
    NonRecoverableCapitalized,
    /// Buyer deducts a rational fraction and capitalizes the remainder with explicit rounding.
    PartialProportional(RationalRate, RoundingMode),
}

/// Deterministic reconciliation status emitted by the ICMR matcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IcmrMatchStatus {
    /// Matched net and fully deductible indirect tax.
    MatchedExact,
    /// Matched with non-recoverable indirect tax capitalized by buyer.
    MatchedAsymmetricNonRecoverableTax,
    /// Matched with partial proportional indirect tax credit.
    MatchedPartialTaxCredit,
    /// Cash in transit confirmed before cutoff (`T_close + 1` auto-reverse).
    TimingCashTransit,
    /// Physical goods in transit before cutoff (off-balance bridge + FX separation).
    TimingGoodsTransit,
    /// Unexplained mismatch blocking consolidated hard close.
    UnresolvedDiff,
}

/// Transfer direction relative to parent ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransferDirection {
    /// Parent -> subsidiary: 100% URP attributed to parent.
    Downstream,
    /// Subsidiary -> parent/sister: URP split between parent and NCI (`10000 - ownership_bps`).
    Upstream,
}

/// Validated map of jurisdiction-supplied account codes keyed by canonical role name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldingAccountMap(BTreeMap<String, String>);

impl HoldingAccountMap {
    /// Validates that every role in [`REQUIRED_ACCOUNT_ROLES`] is present and non-empty.
    pub fn from_str_map(raw: &BTreeMap<String, String>) -> Result<Self, ProblemDetails> {
        let mut map = BTreeMap::new();
        for key in REQUIRED_ACCOUNT_ROLES.split_whitespace() {
            let v = raw.get(key).filter(|s| !s.trim().is_empty());
            let v = v.ok_or_else(|| bad_input(format!("missing role `{key}`")))?;
            map.insert(key.to_owned(), v.clone());
        }
        Ok(Self(map))
    }

    /// Resolves the account code for a canonical role name.
    pub fn code(&self, role: &str) -> Result<&str, ProblemDetails> {
        let v = self
            .0
            .get(role)
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty());
        v.ok_or_else(|| bad_input(format!("missing role `{role}`")))
    }
}
