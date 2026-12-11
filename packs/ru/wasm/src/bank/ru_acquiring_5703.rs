//! Settlement of funds in transit (`57.03`) and recognition of acquiring commission under 425-ФЗ.

#![forbid(unsafe_code)]

use crate::math::PackErr;
use alloc::{string::String, vec::Vec};

/// Acquiring slip input for `57.03` settlement computation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquiringSlipInput {
    /// Gross slip amount in minor units.
    pub gross_minor: i64,
    /// Withheld acquiring fee in minor units.
    pub fee_minor: i64,
    /// ISO 4217 currency code (must be `"RUB"`).
    pub currency: String,
    /// True for SBP transfers (VAT-exempt).
    pub is_sbp: bool,
}

/// Input VAT leg from a fee tax quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeTaxLeg {
    /// Taxable fee base in minor units.
    pub base_minor: i64,
    /// Input VAT amount in minor units.
    pub tax_minor: i64,
}

/// Fee tax quote summary for non-SBP acquiring slips with positive fee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeTaxQuote {
    /// Quoted basis total in minor units.
    pub basis_minor: i64,
    /// Input VAT legs.
    pub legs: Vec<FeeTaxLeg>,
}

/// Single double-entry posting line against `57.03`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Posting {
    /// Debit GL account (`51`, `91.02`, `19.04`).
    pub debit: &'static str,
    /// Credit GL account (`57.03`).
    pub credit: &'static str,
    /// Positive amount in minor units.
    pub amount_minor: i64,
}

/// Cash-basis split event emitted alongside postings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashBasisSplitEvent {
    /// Settlement date (`YYYY-MM-DD`).
    pub settlement_date: String,
    /// Gross income in minor units.
    pub gross_income_minor: i64,
    /// Withheld fee in minor units.
    pub withheld_fee_minor: i64,
}

/// Complete `57.03` settlement posting output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementPosting {
    /// Positive postings (`51`, `91.02`, `19.04` -> `57.03`).
    pub entries: Vec<Posting>,
    /// Cash-basis split event.
    pub cash_basis: CashBasisSplitEvent,
}

/// Compute `57.03` settlement postings and cash-basis split event using pure integer math.
pub fn compute_settlement(
    settlement_date: &str,
    slip: &AcquiringSlipInput,
    quote: Option<&FeeTaxQuote>,
) -> Result<SettlementPosting, PackErr> {
    if slip.currency != "RUB" {
        return Err(PackErr::invalid("expected ruble settlement"));
    }
    if slip.gross_minor < 0 || slip.fee_minor < 0 {
        return Err(PackErr::invalid(
            "acquiring gross and fee must be non-negative",
        ));
    }
    let net_minor = slip
        .gross_minor
        .checked_sub(slip.fee_minor)
        .filter(|n| *n >= 0)
        .ok_or_else(|| PackErr::invalid("acquiring fee exceeds gross amount"))?;

    let vat_minor = if slip.is_sbp || slip.fee_minor == 0 {
        0
    } else {
        let q = quote.ok_or_else(|| PackErr::invalid("missing fee quote"))?;
        let mut vat = 0_i64;
        let mut basis = 0_i64;
        for leg in &q.legs {
            if leg.base_minor < 0 || leg.tax_minor < 0 {
                return Err(PackErr::invalid("negative input VAT basis or tax"));
            }
            vat = vat
                .checked_add(leg.tax_minor)
                .ok_or_else(|| PackErr::invalid("VAT overflow"))?;
            basis = basis
                .checked_add(leg.base_minor)
                .ok_or_else(|| PackErr::invalid("basis overflow"))?;
        }
        let reconstructed = basis
            .checked_add(vat)
            .ok_or_else(|| PackErr::invalid("fee reconstruction overflow"))?;
        if basis != q.basis_minor || reconstructed != slip.fee_minor {
            return Err(PackErr::invalid(
                "quoted fee basis and input VAT differ from settlement fee",
            ));
        }
        vat
    };

    let expense_minor = slip
        .fee_minor
        .checked_sub(vat_minor)
        .ok_or_else(|| PackErr::invalid("expense underflow"))?;

    let entries = [
        ("51", net_minor),
        ("91.02", expense_minor),
        ("19.04", vat_minor),
    ]
    .into_iter()
    .filter(|(_, amount)| *amount > 0)
    .map(|(debit, amount_minor)| Posting {
        debit,
        credit: "57.03",
        amount_minor,
    })
    .collect();

    Ok(SettlementPosting {
        entries,
        cash_basis: CashBasisSplitEvent {
            settlement_date: settlement_date.into(),
            gross_income_minor: slip.gross_minor,
            withheld_fee_minor: slip.fee_minor,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquiring_5703_splits_net_expense_and_input_vat() {
        let slip = AcquiringSlipInput {
            gross_minor: 100_000,
            fee_minor: 2_440,
            currency: "RUB".into(),
            is_sbp: false,
        };
        let quote = FeeTaxQuote {
            basis_minor: 2_000,
            legs: vec![FeeTaxLeg {
                base_minor: 2_000,
                tax_minor: 440,
            }],
        };
        let out = compute_settlement("2026-12-08", &slip, Some(&quote)).expect("settlement");
        assert_eq!(out.entries.len(), 3);
        assert_eq!(out.entries[0].debit, "51");
        assert_eq!(out.entries[0].amount_minor, 97_560);
        assert_eq!(out.entries[1].debit, "91.02");
        assert_eq!(out.entries[1].amount_minor, 2_000);
        assert_eq!(out.entries[2].debit, "19.04");
        assert_eq!(out.entries[2].amount_minor, 440);
    }
}
