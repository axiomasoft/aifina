//! Expanded per-contract settlement balance calculator and explicit-rounding monetary allocation.
//!
//! Pure checked `i128` arithmetic, zero cross-contract netting, zero implicit FX conversion.

use std::collections::BTreeMap;

use aifina_core::{
    CurrencyCode, MAX_GL_MINOR, Money, PartyId, PrefixedUlid, ProblemDetails, RationalRate,
    RoundingMode, apply_rational_rate,
};
use serde::{Deserialize, Serialize};

use super::types::{AccountKind, ReportingRole};

/// One settlement leaf account balance scoped strictly to `(party_id, contract_id, currency)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractAccountBalance {
    /// Counterparty identifier.
    pub party_id: PartyId,
    /// Contract identifier (balances are NEVER netted across different contracts).
    pub contract_id: PrefixedUlid,
    /// Account code for diagnostic reporting.
    pub account_code: String,
    /// Normal side of the account (`Active` or `Passive`).
    pub account_kind: AccountKind,
    /// Expanded statement presentation role from CoA profile.
    pub reporting_role: ReportingRole,
    /// Whether a negative balance on the normal side is forbidden.
    pub disallow_negative_balance: bool,
    /// Accumulated debit turnover in minor units.
    pub debit_total: Money,
    /// Accumulated credit turnover in minor units.
    pub credit_total: Money,
}

/// Expanded net receivable/payable position for one `(party_id, contract_id, currency)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractSettlementLine {
    /// Counterparty identifier.
    pub party_id: PartyId,
    /// Contract identifier.
    pub contract_id: PrefixedUlid,
    /// Settlement currency.
    pub currency: CurrencyCode,
    /// Net receivable contribution (e.g. receivable asset minus contra credit advance VAT).
    pub net_receivable: Money,
    /// Net payable contribution (e.g. payable liability minus contra debit advance VAT).
    pub net_payable: Money,
}

/// Per-currency expanded statement totals (no implicit FX conversion, no rounding).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrencySettlementTotals {
    /// Statement currency.
    pub currency: CurrencyCode,
    /// Total expanded receivables.
    pub receivables_total: Money,
    /// Total expanded payables.
    pub payables_total: Money,
}

/// Expanded settlement report separating contracts and currencies strictly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpandedSettlementReport {
    /// Per-contract expanded positions.
    pub contracts: Vec<ContractSettlementLine>,
    /// Per-currency statement totals.
    pub totals_by_currency: Vec<CurrencySettlementTotals>,
}

/// Validates that a settlement leaf account with `disallow_negative_balance = true`
/// has a non-negative balance on its normal side (`Active`: Dr - Cr >= 0, `Passive`: Cr - Dr >= 0).
pub fn validate_normal_side_balance(
    account_code: &str,
    account_kind: AccountKind,
    disallow_negative_balance: bool,
    debit_minor: i128,
    credit_minor: i128,
) -> Result<i128, ProblemDetails> {
    let normal_balance = match account_kind {
        AccountKind::Active => debit_minor.checked_sub(credit_minor),
        AccountKind::Passive => credit_minor.checked_sub(debit_minor),
        _ => debit_minor.checked_sub(credit_minor),
    }
    .ok_or_else(|| overflow_problem("balance calculation overflow"))?;

    if disallow_negative_balance
        && matches!(account_kind, AccountKind::Active | AccountKind::Passive)
        && normal_balance < 0
    {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.negative_balance_forbidden",
            format!(
                "ERR_NEGATIVE_BALANCE_FORBIDDEN: account `{account_code}` ({}) would have negative normal balance ({normal_balance})",
                account_kind.as_str()
            ),
        )
        .with_status(422));
    }
    Ok(normal_balance)
}

/// Computes expanded settlement balances per `(party_id, contract_id, currency)` without
/// netting across distinct contracts or mixing currencies.
pub fn compute_expanded_settlement_balances(
    rows: &[ContractAccountBalance],
) -> Result<ExpandedSettlementReport, ProblemDetails> {
    #[derive(Default)]
    struct Acc {
        rec_gross: i128,
        rec_vat_contra: i128,
        pay_gross: i128,
        pay_vat_contra: i128,
    }

    let mut per_contract: BTreeMap<(PartyId, PrefixedUlid, CurrencyCode), Acc> = BTreeMap::new();
    for row in rows {
        if row.debit_total.currency != row.credit_total.currency {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.currency_mismatch",
                format!(
                    "account `{}` mixes currencies `{}` and `{}`",
                    row.account_code, row.debit_total.currency, row.credit_total.currency
                ),
            )
            .with_status(422));
        }
        let normal = validate_normal_side_balance(
            &row.account_code,
            row.account_kind,
            row.disallow_negative_balance,
            i128::from(row.debit_total.minor),
            i128::from(row.credit_total.minor),
        )?;
        let key = (
            row.party_id.clone(),
            row.contract_id.clone(),
            row.debit_total.currency,
        );
        let acc = per_contract.entry(key).or_default();
        match row.reporting_role {
            ReportingRole::ReceivableAsset => {
                acc.rec_gross = checked_add_i128(acc.rec_gross, normal)?;
            }
            ReportingRole::ReceivableVatContra => {
                acc.rec_vat_contra = checked_add_i128(acc.rec_vat_contra, normal)?;
            }
            ReportingRole::PayableLiability => {
                acc.pay_gross = checked_add_i128(acc.pay_gross, normal)?;
            }
            ReportingRole::PayableVatContra => {
                acc.pay_vat_contra = checked_add_i128(acc.pay_vat_contra, normal)?;
            }
            ReportingRole::None | ReportingRole::PreTaxProfit => {}
        }
    }

    let mut contracts = Vec::with_capacity(per_contract.len());
    let mut by_ccy: BTreeMap<CurrencyCode, (i128, i128)> = BTreeMap::new();
    for ((party_id, contract_id, currency), acc) in per_contract {
        let net_rec = acc
            .rec_gross
            .checked_sub(acc.rec_vat_contra)
            .ok_or_else(|| overflow_problem("receivable overflow"))?;
        let net_pay = acc
            .pay_gross
            .checked_sub(acc.pay_vat_contra)
            .ok_or_else(|| overflow_problem("payable overflow"))?;
        let entry = by_ccy.entry(currency).or_insert((0, 0));
        entry.0 = checked_add_i128(entry.0, net_rec)?;
        entry.1 = checked_add_i128(entry.1, net_pay)?;
        contracts.push(ContractSettlementLine {
            party_id,
            contract_id,
            currency,
            net_receivable: Money::new(checked_gl_i64(net_rec)?, currency)
                .map_err(|e| overflow_problem(&e.to_string()))?,
            net_payable: Money::new(checked_gl_i64(net_pay)?, currency)
                .map_err(|e| overflow_problem(&e.to_string()))?,
        });
    }

    let mut totals_by_currency = Vec::with_capacity(by_ccy.len());
    for (currency, (rec, pay)) in by_ccy {
        totals_by_currency.push(CurrencySettlementTotals {
            currency,
            receivables_total: Money::new(checked_gl_i64(rec)?, currency)
                .map_err(|e| overflow_problem(&e.to_string()))?,
            payables_total: Money::new(checked_gl_i64(pay)?, currency)
                .map_err(|e| overflow_problem(&e.to_string()))?,
        });
    }

    Ok(ExpandedSettlementReport {
        contracts,
        totals_by_currency,
    })
}

/// Applies a rational rate / monetary division with an explicit `RoundingMode` (zero hidden defaults).
pub fn allocate_monetary_share(
    amount: Money,
    rate: RationalRate,
    rounding: RoundingMode,
) -> Result<Money, ProblemDetails> {
    let minor = apply_rational_rate(amount.minor, rate, rounding).map_err(|e| {
        ProblemDetails::from_code("aifina.ledger.monetary_allocation_error", e.to_string())
            .with_status(422)
    })?;
    Money::new(minor, amount.currency).map_err(|e| overflow_problem(&e.to_string()))
}

pub(super) fn checked_add_i128(a: i128, b: i128) -> Result<i128, ProblemDetails> {
    a.checked_add(b)
        .ok_or_else(|| overflow_problem("i128 intermediate sum overflow"))
}

pub(super) fn checked_gl_i64(v: i128) -> Result<i64, ProblemDetails> {
    let max = i128::from(MAX_GL_MINOR);
    if v < -max || v > max {
        return Err(overflow_problem("monetary total exceeds GL minor ceiling"));
    }
    i64::try_from(v).map_err(|_| overflow_problem("monetary total exceeds i64 range"))
}

fn overflow_problem(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.amount_overflow", detail).with_status(422)
}
