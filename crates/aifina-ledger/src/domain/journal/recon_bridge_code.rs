//! Classification of differences between management and statutory pre-tax profit.
use super::super::coa::BookScope;
use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Explanation attached to every emission of a posting group.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReconBridgeCode {
    /// Equal pre-tax impacts.
    Identical,
    /// Gross and net revenue presentation.
    VatExtractionBridge,
    /// Different recognition dates.
    TimingAccrualDiff,
    /// Different valuation policies.
    ValuationPolicyDiff,
    /// Management-only activity.
    ScopeMgmtOnly,
    /// Permanent tax difference without a book profit difference.
    TaxNonDeductiblePerm,
    /// Current income tax expense.
    CurrentProfitTax,
    /// Temporary tax difference.
    TaxTemporaryDiff,
    /// Correction through opening equity.
    #[serde(rename = "PRIOR_PERIOD_RESTATEMENT_84")]
    PriorPeriodRestatement84,
    /// Consolidation-only emission.
    IntercompanyElimination,
}
impl ReconBridgeCode {
    /// All classifications in the certified bridge, including zero-contribution codes.
    pub const ALL: [Self; 10] = [
        Self::Identical,
        Self::VatExtractionBridge,
        Self::TimingAccrualDiff,
        Self::ValuationPolicyDiff,
        Self::ScopeMgmtOnly,
        Self::TaxNonDeductiblePerm,
        Self::CurrentProfitTax,
        Self::TaxTemporaryDiff,
        Self::PriorPeriodRestatement84,
        Self::IntercompanyElimination,
    ];
    /// Equality classifications cannot explain a nonzero profit difference.
    pub fn requires_equality(self) -> bool {
        matches!(
            self,
            Self::Identical | Self::VatExtractionBridge | Self::TaxNonDeductiblePerm
        )
    }
    /// Persisted classification code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identical => "IDENTICAL",
            Self::VatExtractionBridge => "VAT_EXTRACTION_BRIDGE",
            Self::TimingAccrualDiff => "TIMING_ACCRUAL_DIFF",
            Self::ValuationPolicyDiff => "VALUATION_POLICY_DIFF",
            Self::ScopeMgmtOnly => "SCOPE_MGMT_ONLY",
            Self::TaxNonDeductiblePerm => "TAX_NON_DEDUCTIBLE_PERM",
            Self::CurrentProfitTax => "CURRENT_PROFIT_TAX",
            Self::TaxTemporaryDiff => "TAX_TEMPORARY_DIFF",
            Self::PriorPeriodRestatement84 => "PRIOR_PERIOD_RESTATEMENT_84",
            Self::IntercompanyElimination => "INTERCOMPANY_ELIMINATION",
        }
    }
    /// Required book emissions for one manual or document group.
    pub const fn books(self) -> &'static [BookScope] {
        match self {
            Self::ScopeMgmtOnly => &[BookScope::Mgmt],
            Self::IntercompanyElimination => &[BookScope::MgmtElim],
            _ => &[BookScope::Rsbu, BookScope::Mgmt],
        }
    }
    /// Validate exact book emissions and the signed pre-tax impacts.
    pub fn reconcile(self, pnl: &BTreeMap<BookScope, i128>) -> Result<i128, ProblemDetails> {
        let expected = self.books();
        let delta = pnl
            .get(&BookScope::Mgmt)
            .copied()
            .unwrap_or_default()
            .checked_sub(pnl.get(&BookScope::Rsbu).copied().unwrap_or_default())
            .ok_or_else(|| super::invalid("profit difference overflow"))?;
        if expected.len() != pnl.len()
            || !expected.iter().all(|book| pnl.contains_key(book))
            || (self.requires_equality() && delta != 0)
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.recon_bridge_violation",
                "ERR_RECON_BRIDGE_VIOLATION",
            )
            .with_status(422));
        }
        Ok(delta)
    }
}
