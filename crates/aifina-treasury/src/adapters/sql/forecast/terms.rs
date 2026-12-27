//! Dated treasury facts held in the existing organization-owned information register.
use super::super::helpers::{Row, field, invalid};
use crate::forecast::{
    ar_bayesian_scorer::Receivable,
    query::{CoverAction, CoverOption},
    tax_piggy_bank::{OutflowKind, ScheduledOutflow},
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, RoundingMode, WireMoney,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Availability {
    irreducible_min: WireMoney,
    art76_frozen: WireMoney,
    full_debit_stop: bool,
}

fn terms<T: serde::de::DeserializeOwned>(row: &Row) -> Result<T, ProblemDetails> {
    let value = row.get("terms").ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.treasury.source_unavailable",
            format!(
                "Missing dated treasury terms for {}",
                row.get("id").map_or("resource", String::as_str)
            ),
        )
        .with_status(409)
    })?;
    serde_json::from_str(value).map_err(invalid)
}

fn nonnegative(amount: WireMoney, currency: CurrencyCode) -> Result<i64, ProblemDetails> {
    let n = amount.minor_in(currency).map_err(invalid)?;
    if n < 0 {
        return Err(invalid("Expected nonnegative liquidity amount"));
    }
    Ok(n)
}

pub(super) fn available(
    row: &Row,
    settled: Money,
    held: i64,
) -> Result<(Money, Money), ProblemDetails> {
    if held < 0 {
        return Err(invalid("Expected nonnegative pending hold amount"));
    }
    let terms: Availability = terms(row)?;
    let min = i128::from(nonnegative(terms.irreducible_min, settled.currency)?);
    let frozen = i128::from(nonnegative(terms.art76_frozen, settled.currency)?);
    let gross_positive = i128::from(settled.minor.max(0));
    let restricted = if terms.full_debit_stop {
        gross_positive
    } else {
        let held_applied = i128::from(held).min(gross_positive);
        let after_held = gross_positive - held_applied;
        let min_applied = min.min(after_held);
        let after_min = after_held - min_applied;
        let art76_applied = frozen.min(after_min);
        held_applied + min_applied + art76_applied
    };
    Ok((
        settled,
        Money::new(
            i64::try_from(restricted).map_err(invalid)?,
            settled.currency,
        )
        .map_err(invalid)?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CollectionTerms {
    due_day: BusinessDate,
    collection_day: BusinessDate,
    collected: u32,
    missed: u32,
    recovery_rate_nano: u32,
    rounding: RoundingMode,
    art76: bool,
    red_zsk: bool,
    accelerated_collection: Option<IncrementalCash>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IncrementalCash {
    available_day: BusinessDate,
    capacity: WireMoney,
}

pub(super) fn invoice(
    row: &Row,
    open: Money,
) -> Result<(Receivable, Option<CoverOption>), ProblemDetails> {
    let source_id: PrefixedUlid = field(row, "id")?.parse().map_err(invalid)?;
    let t: CollectionTerms = terms(row)?;
    let offer = match t.accelerated_collection {
        Some(offer) if !t.art76 && !t.red_zsk => {
            let capacity = nonnegative(offer.capacity, open.currency)?;
            if capacity > open.minor {
                return Err(invalid("Accelerated collection exceeds open balance"));
            }
            Some(CoverOption {
                source_id: source_id.clone(),
                action: CoverAction::AccelerateCollection,
                available_day: offer.available_day,
                capacity: Money::new(capacity, open.currency).map_err(invalid)?,
            })
        }
        _ => None,
    };
    Ok((
        Receivable {
            source_id,
            due_day: t.due_day,
            collection_day: t.collection_day,
            open,
            collected: t.collected,
            missed: t.missed,
            recovery_rate_nano: t.recovery_rate_nano,
            rounding: t.rounding,
            art76: t.art76,
            red_zsk: t.red_zsk,
        },
        offer,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PayrollTerms {
    uncovered_net_pay: WireMoney,
}

pub(super) fn payroll(
    row: &Row,
    ccy: CurrencyCode,
) -> Result<Option<ScheduledOutflow>, ProblemDetails> {
    let t: PayrollTerms = terms(row)?;
    if t.uncovered_net_pay.currency != ccy {
        return Ok(None);
    }
    Ok(Some(ScheduledOutflow {
        source_id: field(row, "id")?.parse().map_err(invalid)?,
        due_day: field(row, "tag")?.parse().map_err(invalid)?,
        kind: OutflowKind::Payroll,
        outstanding: Money::try_from(t.uncovered_net_pay).map_err(invalid)?,
    }))
}
