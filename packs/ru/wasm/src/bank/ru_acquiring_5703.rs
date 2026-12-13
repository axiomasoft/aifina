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
    if slip.gross_minor <= 0 || slip.fee_minor < 0 || (slip.is_sbp && quote.is_some()) {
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

use crate::json::{
    JObj, JVal, as_obj, jcs_obj, opt_str, parse_json, req_bool, req_i64, req_minor_str, req_str,
};
use crate::osno::{money_field, mul_div, opt_money_field, wire_money};

fn quote(date: &str, policy: &JObj, basis: i64) -> Result<FeeTaxQuote, PackErr> {
    let num = req_i64(policy, "rate_num")?;
    if basis <= 0
        || num <= 0
        || req_str(policy, "gl_role")? != "vat_input_goods"
        || req_str(policy, "entry_kind")? != "TAX_INPUT"
        || req_str(policy, "valid_from")? > date
        || opt_str(policy, "valid_to")?.is_some_and(|end| date >= end)
    {
        return Err(PackErr::invalid("inactive fee rule"));
    }
    let rounding = crate::math::parse_rounding_mode(req_str(policy, "rounding_mode")?)?;
    let tax_minor = mul_div(
        basis,
        num,
        req_i64(policy, "rate_den")?,
        rounding,
        "fee tax",
    )?;
    Ok(FeeTaxQuote {
        basis_minor: basis,
        legs: alloc::vec![FeeTaxLeg {
            base_minor: basis,
            tax_minor
        }],
    })
}

pub(crate) fn evaluate(date: &str, snapshot: &str, facts: &JObj) -> Result<String, PackErr> {
    let currency = "RUB";
    if opt_str(facts, "method")? == Some("BUSINESS_CARD") {
        // Only the authenticated host snapshot can supply the closing document.
        let raw = parse_json(snapshot)?;
        let policy = as_obj(&raw, "card evidence")?;
        let amount = money_field(facts, "gross", currency)?;
        if amount <= 0 {
            return Err(PackErr::invalid("card amount"));
        }
        let approved = match opt_str(policy, "documentKind")? {
            Some("AO_1") => req_bool(policy, "approved")? && req_bool(policy, "receiptValidated")?,
            Some("UPD_503") => req_bool(policy, "accepted")?,
            _ => false,
        };
        let expense = if approved
            && req_str(policy, "paymentId")? == req_str(facts, "paymentId")?
            && !req_str(policy, "paymentId")?.is_empty()
            && money_field(policy, "gross", currency)? == amount
            && req_str(policy, "recognizedOn")? == date
        {
            amount
        } else {
            0
        };
        return Ok(jcs_obj(&[
            ("kudir_income", wire_money(0, currency)),
            ("expense", wire_money(expense, currency)),
            ("accountable", wire_money(amount, currency)),
            ("debit", JVal::Str("71.01".into())),
            ("credit", JVal::Str("55.04".into())),
        ]));
    }
    let (gross_minor, basis, is_sbp) = if let Some(method) = opt_str(facts, "method")? {
        let exempt = match method {
            "SBP" => true,
            "CARD" | "BNPL" | "SBP_PSP" => false,
            _ => return Err(PackErr::invalid("unknown channel")),
        };
        (
            money_field(facts, "gross", currency)?,
            money_field(facts, "fee_exclusive", currency)?,
            exempt,
        )
    } else {
        let fee = req_minor_str(facts, "feeMinor")?;
        let exempt = req_bool(facts, "isSbp")?;
        if req_str(facts, "currency")? != currency {
            return Err(PackErr::invalid("currency"));
        }
        (
            req_minor_str(facts, "grossMinor")?,
            if exempt || fee == 0 {
                fee
            } else {
                money_field(facts, "fee_exclusive", currency)?
            },
            exempt,
        )
    };
    let mut no_credit = false;
    let q = if !is_sbp && basis > 0 {
        let raw = parse_json(snapshot)?;
        let rule = as_obj(&raw, "fee rule")?;
        no_credit = match opt_str(rule, "deduction_mode")? {
            None | Some("FULL_CREDIT" | "PROPORTIONAL_CREDIT") => false,
            Some("NO_CREDIT") => true,
            _ => return Err(PackErr::invalid("unknown deduction mode")),
        };
        Some(quote(date, rule, basis)?)
    } else {
        None
    };
    let tax = q.as_ref().map_or(0, |q| q.legs[0].tax_minor);
    let fee_minor = basis
        .checked_add(tax)
        .ok_or_else(|| PackErr::invalid("fee overflow"))?;
    if facts.contains_key("feeMinor") && req_minor_str(facts, "feeMinor")? != fee_minor {
        return Err(PackErr::invalid("fee mismatch"));
    }
    let slip = AcquiringSlipInput {
        gross_minor,
        fee_minor,
        currency: currency.into(),
        is_sbp,
    };
    let mut out = compute_settlement(date, &slip, q.as_ref())?;
    if no_credit {
        out.entries.retain(|p| p.debit != "19.04");
        if let Some(expense) = out.entries.iter_mut().find(|p| p.debit == "91.02") {
            expense.amount_minor = fee_minor;
        }
    }
    let bnpl_pending = if opt_str(facts, "method")? == Some("BNPL") {
        let raw = parse_json(snapshot)?;
        let policy = as_obj(&raw, "operator invoice")?;
        !matches!(policy.get("operatorUpdSigned"), Some(JVal::Bool(true)))
    } else {
        false
    };
    let debit = |code| {
        out.entries
            .iter()
            .find(|p| p.debit == code)
            .map_or(0, |p| p.amount_minor)
    };
    let refund = opt_money_field(facts, "refund", currency)?;
    let output = opt_money_field(facts, "output_vat", currency)?;
    if refund < 0 || output < 0 || output > gross_minor {
        return Err(PackErr::invalid("invalid cash adjustments"));
    }
    let income = out
        .cash_basis
        .gross_income_minor
        .checked_sub(output)
        .and_then(|n| n.checked_sub(refund))
        .ok_or_else(|| PackErr::invalid("income overflow"))?;
    Ok(jcs_obj(&[
        (
            "entryCount",
            JVal::Int(i64::try_from(out.entries.len()).map_err(|_| PackErr::invalid("entries"))?),
        ),
        ("bank_receipt", wire_money(debit("51"), currency)),
        ("input_vat", wire_money(debit("19.04"), currency)),
        ("kudir_income", wire_money(income, currency)),
        ("expense", wire_money(debit("91.02"), currency)),
        (
            "kudir_expense",
            wire_money(if bnpl_pending { 0 } else { debit("91.02") }, currency),
        ),
        ("refund_storno", wire_money(-refund, currency)),
    ]))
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
