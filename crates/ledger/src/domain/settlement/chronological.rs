//! Canonical chronological DRMD target simulation for order-independent settlement convergence.

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, RationalRate, RoundingMode};
use serde::{Deserialize, Serialize};

use crate::domain::coa::AccountPolicyValidator;

use super::invalid_settlement;
use super::telescopic_vat::TelescopicVatAllocator;
use super::types::AllocationMode;

/// Kind of immutable economic fact fed into canonical chronological DRMD simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ChronologicalFactKind {
    /// Obligation (invoice or supplier bill). Ordered before Payment on equal `economic_date`.
    Obligation = 0,
    /// Payment (incoming for AR or outgoing for AP).
    Payment = 1,
}

/// One immutable economic fact for order-independent DRMD settlement simulation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChronologicalFact {
    /// Stable deterministic fact identifier (ordered in byte/C order on tie).
    pub id: String,
    /// Fact kind (Obligation precedes Payment on equal date).
    pub kind: ChronologicalFactKind,
    /// Economic date of the fact.
    pub economic_date: BusinessDate,
    /// Positive transaction amount.
    pub amount: Money,
    /// Optional VAT rate applied when this payment opens an advance (ignored on obligations).
    pub advance_vat_rate: Option<RationalRate>,
    /// Explicit rounding mode for advance VAT opening and telescopic slices.
    pub rounding: RoundingMode,
}

/// One canonical settlement edge produced by chronological FIFO matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChronologicalMatch {
    /// Obligation fact ID.
    pub obligation_id: String,
    /// Payment fact ID.
    pub payment_id: String,
    /// Clearing mode (`DirectOnPay` when `d_inv <= d_pay`, `ClearingEntry` when `d_pay < d_inv`).
    pub mode: AllocationMode,
    /// Cleared principal amount.
    pub amount: Money,
    /// Telescopic VAT deducted/restored (`0` for `DirectOnPay`).
    pub vat_cleared: Money,
}

/// Complete deterministic outcome of chronological FIFO matching for one homogeneous contract scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChronologicalOutcome {
    /// Currency of all balances in this scope.
    pub currency: CurrencyCode,
    /// Remaining open obligation balance.
    pub open_obligation_balance: Money,
    /// Remaining open advance balance.
    pub open_advance_balance: Money,
    /// Remaining open advance VAT balance.
    pub open_advance_vat_balance: Money,
    /// Total bank turnover (`sum(payments)` — zero bank inflation).
    pub bank_turnover: Money,
    /// Remaining open principal per fact ID.
    pub open_by_fact: BTreeMap<String, Money>,
    /// Remaining open advance VAT per payment fact ID.
    pub open_vat_by_payment: BTreeMap<String, Money>,
    /// Canonical settlement edges in chronological application order.
    pub matches: Vec<ChronologicalMatch>,
}

/// Simulates exact chronological FIFO matching over immutable facts regardless of input slice order.
///
/// Used both by `REWIND_FULL` DRMD diffing and by `PROP-P3.4-01` order-independence convergence.
pub fn simulate_chronological_fifo(
    currency: CurrencyCode,
    facts: &[ChronologicalFact],
) -> Result<ChronologicalOutcome, ProblemDetails> {
    let mut ordered: Vec<&ChronologicalFact> = facts.iter().collect();
    ordered.sort_by(|a, b| {
        a.economic_date
            .cmp(&b.economic_date)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.id.as_bytes().cmp(b.id.as_bytes()))
    });

    let zero = Money::new(0, currency)
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
    let mut open_obligations: Vec<(String, BusinessDate, i64)> = Vec::new();
    let mut open_advances: Vec<(String, BusinessDate, i64, i64, RoundingMode)> = Vec::new();
    let mut matches = Vec::new();
    let mut bank_total: i128 = 0;

    for fact in ordered {
        if fact.amount.currency != currency {
            return Err(invalid_settlement(
                "aifina.ledger.currency_mismatch",
                format!(
                    "fact `{}` currency `{}` != scope currency `{currency}`",
                    fact.id, fact.amount.currency
                ),
            ));
        }
        if fact.amount.minor <= 0 {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_amount",
                "fact amount must be > 0",
            ));
        }
        match fact.kind {
            ChronologicalFactKind::Obligation => {
                let mut rem = fact.amount.minor;
                for adv in &mut open_advances {
                    if rem == 0 {
                        break;
                    }
                    if adv.2 == 0 {
                        continue;
                    }
                    let take = rem.min(adv.2);
                    let settle_m = Money::new(take, currency).map_err(|e| {
                        invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                    })?;
                    let open_m = Money::new(adv.2, currency).map_err(|e| {
                        invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                    })?;
                    let open_v = Money::new(adv.3, currency).map_err(|e| {
                        invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                    })?;
                    let vat_slice = TelescopicVatAllocator::allocate_vat_slice(
                        settle_m, open_m, open_v, adv.4,
                    )?;
                    adv.2 -= take;
                    adv.3 -= vat_slice.minor;
                    rem -= take;
                    matches.push(ChronologicalMatch {
                        obligation_id: fact.id.clone(),
                        payment_id: adv.0.clone(),
                        mode: AllocationMode::ClearingEntry,
                        amount: settle_m,
                        vat_cleared: vat_slice,
                    });
                }
                open_obligations.push((fact.id.clone(), fact.economic_date, rem));
            }
            ChronologicalFactKind::Payment => {
                bank_total = bank_total
                    .checked_add(i128::from(fact.amount.minor))
                    .ok_or_else(|| {
                        invalid_settlement("aifina.ledger.amount_overflow", "bank sum overflow")
                    })?;
                let mut rem = fact.amount.minor;
                for obl in &mut open_obligations {
                    if rem == 0 {
                        break;
                    }
                    if obl.2 == 0 {
                        continue;
                    }
                    let take = rem.min(obl.2);
                    let settle_m = Money::new(take, currency).map_err(|e| {
                        invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                    })?;
                    obl.2 -= take;
                    rem -= take;
                    matches.push(ChronologicalMatch {
                        obligation_id: obl.0.clone(),
                        payment_id: fact.id.clone(),
                        mode: AllocationMode::DirectOnPay,
                        amount: settle_m,
                        vat_cleared: zero,
                    });
                }
                let adv_vat = if rem > 0 {
                    if let Some(rate) = fact.advance_vat_rate {
                        let rem_m = Money::new(rem, currency).map_err(|e| {
                            invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                        })?;
                        AccountPolicyValidator::allocate_monetary_share(rem_m, rate, fact.rounding)?
                            .minor
                    } else {
                        0
                    }
                } else {
                    0
                };
                open_advances.push((
                    fact.id.clone(),
                    fact.economic_date,
                    rem,
                    adv_vat,
                    fact.rounding,
                ));
            }
        }
    }

    let mut open_by_fact = BTreeMap::new();
    let mut open_vat_by_payment = BTreeMap::new();
    let mut obl_sum: i128 = 0;
    let mut adv_sum: i128 = 0;
    let mut vat_sum: i128 = 0;
    for (id, _, rem) in open_obligations {
        obl_sum += i128::from(rem);
        open_by_fact.insert(
            id,
            Money::new(rem, currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?,
        );
    }
    for (id, _, rem, vat, _) in open_advances {
        adv_sum += i128::from(rem);
        vat_sum += i128::from(vat);
        open_by_fact.insert(
            id.clone(),
            Money::new(rem, currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?,
        );
        open_vat_by_payment.insert(
            id,
            Money::new(vat, currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?,
        );
    }
    let to_money = |v: i128| -> Result<Money, ProblemDetails> {
        let m = i64::try_from(v)
            .map_err(|_| invalid_settlement("aifina.ledger.amount_overflow", "i64 overflow"))?;
        Money::new(m, currency)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))
    };
    Ok(ChronologicalOutcome {
        currency,
        open_obligation_balance: to_money(obl_sum)?,
        open_advance_balance: to_money(adv_sum)?,
        open_advance_vat_balance: to_money(vat_sum)?,
        bank_turnover: to_money(bank_total)?,
        open_by_fact,
        open_vat_by_payment,
        matches,
    })
}
