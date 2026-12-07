//! Core settlement enumerations (`#![forbid(unsafe_code)]`, 0 country tokens).

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use super::invalid_settlement;

/// Counterparty settlement contour (customer receivables vs supplier payables).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SettlementSide {
    /// Accounts receivable (customer side).
    Ar,
    /// Accounts payable (supplier side).
    Ap,
}

/// Classification of an open item in `fin_open_item`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OpenItemKind {
    /// Customer receivable obligation.
    ArInvoice,
    /// Customer prepayment / advance received.
    ArAdvance,
    /// Supplier payable obligation.
    ApBill,
    /// Supplier prepayment / advance issued.
    ApAdvance,
    /// Customer credit memo adjustment.
    ArCreditMemo,
    /// Supplier debit memo adjustment.
    ApDebitMemo,
    /// Direct-on-pay customer payment leg cleared immediately in the same TX.
    ArOverpayment,
    /// Direct-on-pay supplier payment leg cleared immediately in the same TX.
    ApOverpayment,
}

impl OpenItemKind {
    /// Canonical SQL/wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ArInvoice => "AR_INVOICE",
            Self::ArAdvance => "AR_ADVANCE",
            Self::ApBill => "AP_BILL",
            Self::ApAdvance => "AP_ADVANCE",
            Self::ArCreditMemo => "AR_CREDIT_MEMO",
            Self::ApDebitMemo => "AP_DEBIT_MEMO",
            Self::ArOverpayment => "AR_OVERPAYMENT",
            Self::ApOverpayment => "AP_OVERPAYMENT",
        }
    }

    /// Parses canonical SQL string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "AR_INVOICE" => Ok(Self::ArInvoice),
            "AR_ADVANCE" => Ok(Self::ArAdvance),
            "AP_BILL" => Ok(Self::ApBill),
            "AP_ADVANCE" => Ok(Self::ApAdvance),
            "AR_CREDIT_MEMO" => Ok(Self::ArCreditMemo),
            "AP_DEBIT_MEMO" => Ok(Self::ApDebitMemo),
            "AR_OVERPAYMENT" => Ok(Self::ArOverpayment),
            "AP_OVERPAYMENT" => Ok(Self::ApOverpayment),
            other => Err(invalid_settlement(
                "aifina.ledger.invalid_open_item_kind",
                format!("unknown item_kind `{other}`"),
            )),
        }
    }

    /// Returns the settlement side (AR or AP) of this open item kind.
    #[must_use]
    pub const fn side(self) -> SettlementSide {
        match self {
            Self::ArInvoice | Self::ArAdvance | Self::ArCreditMemo | Self::ArOverpayment => {
                SettlementSide::Ar
            }
            Self::ApBill | Self::ApAdvance | Self::ApDebitMemo | Self::ApOverpayment => {
                SettlementSide::Ap
            }
        }
    }

    /// True if this item represents an economic advance subject to advance VAT tracking.
    #[must_use]
    pub const fn is_advance(self) -> bool {
        matches!(self, Self::ArAdvance | Self::ApAdvance)
    }

    /// True if this item represents a commercial obligation (invoice/bill).
    #[must_use]
    pub const fn is_obligation(self) -> bool {
        matches!(self, Self::ArInvoice | Self::ApBill)
    }

    /// Default leg role when clearing this open item.
    #[must_use]
    pub const fn clearing_leg_role(self) -> SettlementLegRole {
        match self {
            Self::ArInvoice | Self::ApAdvance | Self::ApDebitMemo | Self::ApOverpayment => {
                SettlementLegRole::DebitObligation
            }
            Self::ArAdvance | Self::ApBill | Self::ArCreditMemo | Self::ArOverpayment => {
                SettlementLegRole::CreditSettlement
            }
        }
    }
}

/// Lifecycle status of a `fin_open_item`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OpenItemStatus {
    /// Positive remaining open balance.
    Open,
    /// Fully cleared to zero across all 4 measures.
    Cleared,
    /// Written off to zero across all 4 measures with explicit reason.
    WrittenOff,
}

impl OpenItemStatus {
    /// Canonical SQL/wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Cleared => "CLEARED",
            Self::WrittenOff => "WRITTEN_OFF",
        }
    }

    /// Parses canonical SQL string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "OPEN" => Ok(Self::Open),
            "CLEARED" => Ok(Self::Cleared),
            "WRITTEN_OFF" => Ok(Self::WrittenOff),
            other => Err(invalid_settlement(
                "aifina.ledger.invalid_open_item_status",
                format!("unknown status `{other}`"),
            )),
        }
    }
}

/// Foreign-exchange valuation policy pinned to an open item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FxSettlementMode {
    /// Functional currency item with no FX valuation.
    None,
    /// Spot-rate monetary valuation.
    MonetarySpot,
    /// Advance locked at historical rate.
    AdvanceHistoricalLocked,
    /// Contract-defined currency unit clause.
    UeContractRate,
}

impl FxSettlementMode {
    /// Canonical SQL/wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::MonetarySpot => "MONETARY_SPOT",
            Self::AdvanceHistoricalLocked => "ADVANCE_HISTORICAL_LOCKED",
            Self::UeContractRate => "UE_CONTRACT_RATE",
        }
    }

    /// Parses canonical SQL string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "NONE" => Ok(Self::None),
            "MONETARY_SPOT" => Ok(Self::MonetarySpot),
            "ADVANCE_HISTORICAL_LOCKED" => Ok(Self::AdvanceHistoricalLocked),
            "UE_CONTRACT_RATE" => Ok(Self::UeContractRate),
            other => Err(invalid_settlement(
                "aifina.ledger.invalid_fx_mode",
                format!("unknown fx_settlement_mode `{other}`"),
            )),
        }
    }
}

/// Kind of N-ary settlement batch in `fin_settlement_batch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SettlementBatchKind {
    /// Standard settlement clearing.
    Clearing,
    /// Multi-party / tripartite netting.
    TripartiteNetting,
    /// Credit/debit memo adjustment.
    UkdAdjustment,
    /// Exact inverse reversal of a prior batch.
    Unallocation,
    /// Single-leg bad-debt or balance write-off with mandatory reason.
    WriteOff,
}

impl SettlementBatchKind {
    /// Canonical SQL/wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clearing => "CLEARING",
            Self::TripartiteNetting => "TRIPARTITE_NETTING",
            Self::UkdAdjustment => "UKD_ADJUSTMENT",
            Self::Unallocation => "UNALLOCATION",
            Self::WriteOff => "WRITE_OFF",
        }
    }

    /// Parses canonical SQL string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "CLEARING" => Ok(Self::Clearing),
            "TRIPARTITE_NETTING" => Ok(Self::TripartiteNetting),
            "UKD_ADJUSTMENT" => Ok(Self::UkdAdjustment),
            "UNALLOCATION" => Ok(Self::Unallocation),
            "WRITE_OFF" => Ok(Self::WriteOff),
            other => Err(invalid_settlement(
                "aifina.ledger.invalid_batch_kind",
                format!("unknown batch_kind `{other}`"),
            )),
        }
    }
}

/// Clearing mode recorded on `fin_settlement_batch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocationMode {
    /// Direct settlement on payment (`d_inv <= d_pay`).
    DirectOnPay,
    /// Chronological advance clearing (`d_adv < d_inv`) or closed-period 2-leg reclass.
    ClearingEntry,
    /// Open-period 4-leg retrospective payment reclassification (`d_inv <= d_adv`).
    RetroReclass,
    /// Tripartite / multi-contract netting.
    #[serde(rename = "tripartite_410gk")]
    Tripartite410gk,
    /// Explicit unallocation prior to storno or DRMD rewind.
    UnallocationStorno,
}

impl AllocationMode {
    /// Canonical SQL/wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectOnPay => "direct_on_pay",
            Self::ClearingEntry => "clearing_entry",
            Self::RetroReclass => "retro_reclass",
            Self::Tripartite410gk => "tripartite_410gk",
            Self::UnallocationStorno => "unallocation_storno",
        }
    }

    /// Parses canonical SQL string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "direct_on_pay" => Ok(Self::DirectOnPay),
            "clearing_entry" => Ok(Self::ClearingEntry),
            "retro_reclass" => Ok(Self::RetroReclass),
            "tripartite_410gk" => Ok(Self::Tripartite410gk),
            "unallocation_storno" => Ok(Self::UnallocationStorno),
            other => Err(invalid_settlement(
                "aifina.ledger.invalid_allocation_mode",
                format!("unknown allocation_mode `{other}`"),
            )),
        }
    }
}

/// Role of a leg within an N-ary settlement batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SettlementLegRole {
    /// Obligation side (debit-normal balance being cleared).
    DebitObligation,
    /// Settlement side (credit-normal balance being cleared).
    CreditSettlement,
}

impl SettlementLegRole {
    /// Canonical SQL/wire representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DebitObligation => "DEBIT_OBLIGATION",
            Self::CreditSettlement => "CREDIT_SETTLEMENT",
        }
    }

    /// Parses canonical SQL string.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "DEBIT_OBLIGATION" => Ok(Self::DebitObligation),
            "CREDIT_SETTLEMENT" => Ok(Self::CreditSettlement),
            other => Err(invalid_settlement(
                "aifina.ledger.invalid_leg_role",
                format!("unknown leg_role `{other}`"),
            )),
        }
    }
}

pub use super::period_enums::{PeriodLockState, ReclassPolicy, TaxPeriodLockState, VatSheetKind};
