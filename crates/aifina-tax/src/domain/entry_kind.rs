//! Semantic classification of an immutable tax ledger entry.
use serde::{Deserialize, Serialize};

/// Ledger classification supplied by a signed rule or period procedure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EntryKind {
    /// Taxable basis.
    TaxBase,
    /// Output tax.
    TaxOutput,
    /// Input tax credit.
    TaxInput,
    /// Advance tax.
    TaxAdvance,
    /// Reverse-charge tax.
    TaxReverseCharge,
    /// Tax withheld at source.
    TaxWithheld,
    /// Temporary book-to-tax difference.
    BookTaxDiffTemp,
    /// Permanent book-to-tax difference.
    BookTaxDiffPerm,
    /// Tax loss carried forward.
    LossCarryforward,
    /// Liability payable to the treasury.
    TreasuryLiability,
    /// Payment to the treasury.
    TreasuryPayment,
    /// Accrued penalty.
    PenaltyAccrual,
    /// Turnover counted towards a threshold.
    TurnoverBasis,
}

impl EntryKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::TaxBase => "TAX_BASE",
            Self::TaxOutput => "TAX_OUTPUT",
            Self::TaxInput => "TAX_INPUT",
            Self::TaxAdvance => "TAX_ADVANCE",
            Self::TaxReverseCharge => "TAX_REVERSE_CHARGE",
            Self::TaxWithheld => "TAX_WITHHELD",
            Self::BookTaxDiffTemp => "BOOK_TAX_DIFF_TEMP",
            Self::BookTaxDiffPerm => "BOOK_TAX_DIFF_PERM",
            Self::LossCarryforward => "LOSS_CARRYFORWARD",
            Self::TreasuryLiability => "TREASURY_LIABILITY",
            Self::TreasuryPayment => "TREASURY_PAYMENT",
            Self::PenaltyAccrual => "PENALTY_ACCRUAL",
            Self::TurnoverBasis => "TURNOVER_BASIS",
        }
    }
}
