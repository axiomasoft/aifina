//! Advance-lot offset chain reconciliation with idempotent replay, expense reasons, and access guard.

use std::collections::BTreeSet;

use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, TenantCtx, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

/// Classification of one immutable event in an advance-lot offset chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AdvanceEventKind {
    /// Initial advance payment received/posted for the lot.
    AdvanceReceived,
    /// Partial shipment/delivery offsetting part of the advance.
    ShipmentApplied,
    /// Return against an earlier shipment, restoring part of the advance.
    ShipmentReturned,
    /// Expense candidate held because a required recognition condition is missing.
    ExpenseUnrecognized {
        /// Date recognition was evaluated.
        evaluated_on: BusinessDate,
        /// Explicit missing condition explaining why the expense is not recognized.
        missing_condition: String,
    },
}

/// One immutable advance-lot movement sourced from the register.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceLotEvent {
    /// Stable event ID used to prevent double offset on replay.
    pub event_id: String,
    /// Primary document identifier.
    pub source_doc_id: String,
    /// Lot identifier isolating advance balances.
    pub lot_id: String,
    /// Direction scope for access filtering.
    pub direction_id: String,
    /// Business date of the event.
    pub event_date: BusinessDate,
    /// Positive event amount in exact minor units.
    pub amount: Money,
    /// Event classification.
    pub event_kind: AdvanceEventKind,
}

/// Held expense entry surfaced with its missing recognition condition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnrecognizedExpenseRef {
    /// Event ID of the held expense.
    pub event_id: String,
    /// Primary document ID.
    pub source_doc_id: String,
    /// Unrecognized amount.
    pub amount: Money,
    /// Evaluation date.
    pub evaluated_on: BusinessDate,
    /// Explicit missing recognition condition.
    pub missing_condition: String,
}

/// Reconciled advance-lot summary preserving `net_applied + remaining_advance == advance_total`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceLotSummary {
    /// Lot identifier.
    pub lot_id: String,
    /// Reporting currency.
    pub currency: CurrencyCode,
    /// Total advance recorded for the lot.
    pub advance_total: Money,
    /// Gross shipments applied before returns.
    pub gross_applied: Money,
    /// Returns restoring previously applied advance.
    pub returned_total: Money,
    /// Net applied (`gross_applied - returned_total`).
    pub net_applied: Money,
    /// Remaining advance (`advance_total - net_applied`).
    pub remaining_advance: Money,
    /// Held unrecognized expenses with explicit reasons.
    pub unrecognized_expenses: Vec<UnrecognizedExpenseRef>,
    /// Verifiable canonical SHA-256 reference of the lot summary.
    pub audit_ref: String,
}

/// Authorized drilldown view separating line disclosure and export from summary verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceLotView {
    /// Verifiable opaque digest preserved even when drilldown detail is paused.
    pub audit_ref: String,
    /// True when detailed lines were suppressed by the rollback/pause switch.
    pub detail_paused: bool,
    /// Export allowed under current rights.
    pub export_allowed: bool,
    /// Full summary when detail is active and authorized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<AdvanceLotSummary>,
    /// Visible ordered chain events (empty when paused).
    #[serde(default)]
    pub chain_events: Vec<AdvanceLotEvent>,
}

fn err(code: &'static str, status: u16, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail).with_status(status)
}

/// Reconciles one lot's advance, shipment, return, and unrecognized-expense chain.
///
/// Deduplicates repeated `event_id` entries so replay never double-offsets the advance.
pub fn reconcile_advance_lot(
    lot_id: &str,
    currency: CurrencyCode,
    events: &[AdvanceLotEvent],
) -> Result<AdvanceLotSummary, ProblemDetails> {
    let mut seen = BTreeSet::new();
    let mut advance_total = Money::zero(currency);
    let mut gross_applied = Money::zero(currency);
    let mut returned_total = Money::zero(currency);
    let mut unrecognized_expenses = Vec::new();

    for ev in events {
        if ev.lot_id != lot_id {
            continue;
        }
        if !seen.insert(ev.event_id.as_str()) {
            continue;
        }
        if ev.amount.currency != currency || ev.amount.minor < 0 {
            return Err(err(
                "aifina.tax.invalid_advance_event",
                422,
                format!(
                    "event `{}` has invalid currency or negative amount",
                    ev.event_id
                ),
            ));
        }
        match &ev.event_kind {
            AdvanceEventKind::AdvanceReceived => {
                advance_total = advance_total
                    .checked_add(ev.amount)
                    .map_err(|e| err("aifina.tax.calc_overflow", 422, e.to_string()))?;
            }
            AdvanceEventKind::ShipmentApplied => {
                let next_gross = gross_applied
                    .checked_add(ev.amount)
                    .map_err(|e| err("aifina.tax.calc_overflow", 422, e.to_string()))?;
                let next_net = next_gross
                    .checked_sub(returned_total)
                    .map_err(|e| err("aifina.tax.calc_overflow", 422, e.to_string()))?;
                if next_net.minor > advance_total.minor {
                    return Err(err(
                        "aifina.tax.advance_over_offset",
                        422,
                        format!(
                            "shipment `{}` exceeds available advance on lot `{lot_id}`",
                            ev.event_id
                        ),
                    ));
                }
                gross_applied = next_gross;
            }
            AdvanceEventKind::ShipmentReturned => {
                let next_ret = returned_total
                    .checked_add(ev.amount)
                    .map_err(|e| err("aifina.tax.calc_overflow", 422, e.to_string()))?;
                if next_ret.minor > gross_applied.minor {
                    return Err(err(
                        "aifina.tax.return_exceeds_applied",
                        422,
                        format!(
                            "return `{}` exceeds applied shipments on lot `{lot_id}`",
                            ev.event_id
                        ),
                    ));
                }
                returned_total = next_ret;
            }
            AdvanceEventKind::ExpenseUnrecognized {
                evaluated_on,
                missing_condition,
            } => {
                if missing_condition.trim().is_empty() {
                    return Err(err(
                        "aifina.tax.invalid_advance_event",
                        422,
                        "unrecognized expense must record a missing_condition",
                    ));
                }
                unrecognized_expenses.push(UnrecognizedExpenseRef {
                    event_id: ev.event_id.clone(),
                    source_doc_id: ev.source_doc_id.clone(),
                    amount: ev.amount,
                    evaluated_on: *evaluated_on,
                    missing_condition: missing_condition.clone(),
                });
            }
        }
    }

    let net_applied = gross_applied
        .checked_sub(returned_total)
        .map_err(|e| err("aifina.tax.calc_overflow", 422, e.to_string()))?;
    let remaining_advance = advance_total
        .checked_sub(net_applied)
        .map_err(|e| err("aifina.tax.calc_overflow", 422, e.to_string()))?;
    let audit_ref = jcs_sha256_hex(&(
        lot_id,
        currency,
        advance_total,
        gross_applied,
        returned_total,
        net_applied,
        remaining_advance,
        unrecognized_expenses.len(),
    ))
    .map_err(|e| err("aifina.tax.invalid_context", 422, e.to_string()))?;

    Ok(AdvanceLotSummary {
        lot_id: lot_id.to_owned(),
        currency,
        advance_total,
        gross_applied,
        returned_total,
        net_applied,
        remaining_advance,
        unrecognized_expenses,
        audit_ref,
    })
}

/// Authorizes and projects an advance-lot drilldown for the caller's current rights and direction.
pub fn view_advance_lot(
    ctx: &TenantCtx,
    lot_id: &str,
    currency: CurrencyCode,
    events: &[AdvanceLotEvent],
    can_read_register: bool,
    can_export: bool,
    detail_enabled: bool,
) -> Result<AdvanceLotView, ProblemDetails> {
    if !can_read_register {
        return Err(err(
            "aifina.authz.access_denied",
            403,
            "role lacks capability tax.register.read",
        ));
    }
    let scoped: Vec<AdvanceLotEvent> = events
        .iter()
        .filter(|ev| {
            ev.lot_id == lot_id
                && (ctx.visible_direction_ids == "*"
                    || ctx
                        .visible_direction_ids
                        .split(',')
                        .any(|d| d.trim() == ev.direction_id))
        })
        .cloned()
        .collect();
    if events.iter().any(|ev| ev.lot_id == lot_id) && scoped.is_empty() {
        return Err(err(
            "aifina.authz.access_denied",
            403,
            "advance lot is outside visible directions",
        ));
    }
    let summary = reconcile_advance_lot(lot_id, currency, &scoped)?;
    let audit_ref = summary.audit_ref.clone();
    if !detail_enabled {
        return Ok(AdvanceLotView {
            audit_ref,
            detail_paused: true,
            export_allowed: false,
            summary: None,
            chain_events: Vec::new(),
        });
    }
    Ok(AdvanceLotView {
        audit_ref,
        detail_paused: false,
        export_allowed: can_export,
        summary: Some(summary),
        chain_events: scoped,
    })
}
