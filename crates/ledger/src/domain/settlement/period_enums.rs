//! Period lock and retrospective reclassification policy enumerations (0 country tokens).

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use super::invalid_settlement;

/// Financial period lock state read from `fin_period_lock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PeriodLockState {
    /// Open for normal posting and open-period DRMD rewind.
    Open,
    /// Soft-closed; requires explicit admission.
    SoftClosed,
    /// Hard-closed; immutable to retrospective reclassification.
    HardClosed,
    /// Permanently sealed after statutory statement approval.
    BfoApprovedSealed,
}

impl PeriodLockState {
    /// True when the period is open for unrestricted posting and `REWIND_FULL`.
    #[must_use]
    pub const fn is_open_for_rewind(self) -> bool {
        matches!(self, Self::Open)
    }

    /// Canonical SQL/wire status string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::SoftClosed => "SOFT_CLOSED",
            Self::HardClosed => "HARD_CLOSED",
            Self::BfoApprovedSealed => "BFO_APPROVED_SEALED",
        }
    }

    /// Parses canonical SQL status string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "OPEN" => Ok(Self::Open),
            "SOFT_CLOSED" => Ok(Self::SoftClosed),
            "HARD_CLOSED" => Ok(Self::HardClosed),
            "BFO_APPROVED_SEALED" => Ok(Self::BfoApprovedSealed),
            other => Err(invalid_settlement(
                "aifina.ledger.invalid_period_lock",
                format!("unknown period lock `{other}`"),
            )),
        }
    }
}

/// Tax period lock state read from `fin_tax_period_lock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxPeriodLockState {
    /// Tax period is open for main-sheet filings.
    Open,
    /// Tax declaration filed and irreversibly locked (`main` sheet forbidden).
    FiledLocked,
}

impl TaxPeriodLockState {
    /// Parses canonical SQL status string (normalizing legacy filed aliases).
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "OPEN" => Ok(Self::Open),
            "FILED_LOCKED" | "DECLARATION_FILED" | "CAMERAL_CLOSED_SEALED" => Ok(Self::FiledLocked),
            other => Err(invalid_settlement(
                "aifina.ledger.invalid_tax_period_lock",
                format!("unknown tax period lock `{other}`"),
            )),
        }
    }
}

/// VAT register sheet kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VatSheetKind {
    /// Current main register sheet.
    Main,
    /// Additional adjustment sheet for a filed tax period.
    AdditionalSheet,
}

impl VatSheetKind {
    /// Canonical SQL/wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::AdditionalSheet => "additional_sheet",
        }
    }
}

/// Retrospective reclassification policy chosen by `ReclassDateRouter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReclassPolicy {
    /// Both financial and tax periods are open: 4-leg reclass on `d_adv` + full DRMD rewind.
    RewindFull,
    /// Closed financial or filed tax period: 2-leg clearing on `first_open_date`, open remainder only.
    OpenRemainderOnly,
}
