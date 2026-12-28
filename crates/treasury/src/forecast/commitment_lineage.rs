//! Durable lineage from budget commitment to invoice, partial/full bank execution and reversal.
//!
//! Matching strictly uses durable identifiers (`obligation_id`, `invoice_id`, `request_id`).
//! Identical amounts and due dates never establish identity.
use crate::{
    bdds_guard::invalid,
    forecast::tax_piggy_bank::{OutflowKind, ScheduledOutflow},
    payment_request::PaymentRequestState,
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// One budgeted or recurring obligation tracked across its lifecycle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommitmentRecord {
    /// Durable identifier shared across budget, recurrence, invoice and settlements.
    pub obligation_id: PrefixedUlid,
    /// Owning organization.
    pub org_id: OrgId,
    /// Scheduled due date.
    pub due_day: BusinessDate,
    /// Settlement currency.
    pub currency: CurrencyCode,
    /// Original budgeted amount (minor units, strictly positive).
    pub budget_minor: i64,
    /// Confirmed invoice refining this obligation (never summed on top of budget).
    pub linked_invoice_id: Option<PrefixedUlid>,
    /// Optional refined amount from the confirmed linked invoice (minor units, non-negative).
    pub linked_invoice_minor: Option<i64>,
    /// Optional linked payment request ID.
    pub linked_request_id: Option<PrefixedUlid>,
}

/// One bank payment execution submitted for reconciliation against tracked commitments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BankExecutionFact {
    /// Unique bank execution identifier (used for idempotency).
    pub execution_id: PrefixedUlid,
    /// Owning organization.
    pub org_id: OrgId,
    /// Durable link to the obligation, if confirmed.
    pub obligation_id: Option<PrefixedUlid>,
    /// Durable link to the invoice, if confirmed.
    pub invoice_id: Option<PrefixedUlid>,
    /// Durable link to the payment request, if confirmed.
    pub request_id: Option<PrefixedUlid>,
    /// Paid amount (strictly positive).
    pub amount: Money,
    /// Value date reported by the bank.
    pub booked_on: BusinessDate,
    /// True only when the bank statement slice reflected in opening cash already includes this debit.
    pub statement_synced: bool,
}

/// Cancellation/reversal of a prior bank execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReversalFact {
    /// Unique reversal identifier (used for idempotency).
    pub reversal_id: PrefixedUlid,
    /// Owning organization.
    pub org_id: OrgId,
    /// Original bank execution being reversed.
    pub execution_id: PrefixedUlid,
    /// Reversed amount (strictly positive).
    pub amount: Money,
    /// Only a confirmed correction restores open commitment balance.
    pub confirmed: bool,
    /// True only when the statement cut already reflects the restored cash.
    pub statement_synced: bool,
}

/// Classification of one bank execution during reconciliation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FactStatus {
    /// Uniquely matched via durable link on a statement-synced slice and applied to open balance.
    Applied,
    /// Exact replay of an already processed `execution_id` (zero additional reduction).
    DuplicateIgnored,
    /// Execution arrived ahead of the bank statement slice; held until opening balance catches up.
    PendingStatementSync,
    /// No durable link matched; amount and date alone never merge obligations.
    UnmatchedForReview,
    /// Conflicting or non-unique durable links; sent to manual reconciliation.
    AmbiguousForReview,
    /// Execution carries a bank value date strictly after `as_of_day` and cannot reduce the current plan.
    FutureDatedForReview,
    /// Payment exceeds remaining open balance; held for reconciliation without touching other rows.
    OverpaymentForReview,
}

/// Classification of one reversal during reconciliation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReversalStatus {
    /// Confirmed reversal restored cash and open balance on a synced cut.
    Restored,
    /// Exact replay of an already processed `reversal_id`.
    DuplicateIgnored,
    /// Unconfirmed cancellation cannot restore open obligation balance.
    UnconfirmedIgnored,
    /// Reversal arrived ahead of the bank statement slice.
    PendingStatementSync,
    /// Unknown original execution, conflicting amount, or excess reversal sent to review.
    AmbiguousForReview,
}

/// Reconciliation outcome for one execution fact.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactOutcome {
    /// Bank execution identifier.
    pub execution_id: PrefixedUlid,
    /// Matched obligation when uniquely resolved.
    pub obligation_id: Option<PrefixedUlid>,
    /// Outcome status.
    pub status: FactStatus,
    /// Amount applied to the obligation (`0` unless `Applied`).
    pub applied: WireMoney,
}

/// Reconciliation outcome for one reversal fact.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReversalOutcome {
    /// Reversal identifier.
    pub reversal_id: PrefixedUlid,
    /// Original execution identifier.
    pub execution_id: PrefixedUlid,
    /// Matched obligation when resolved.
    pub obligation_id: Option<PrefixedUlid>,
    /// Outcome status.
    pub status: ReversalStatus,
    /// Amount restored to the obligation (`0` unless `Restored`).
    pub restored: WireMoney,
}

/// Current remaining open obligation after applying synced facts and confirmed reversals.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCommitment {
    /// Durable obligation identifier.
    pub obligation_id: PrefixedUlid,
    /// Scheduled due date.
    pub due_day: BusinessDate,
    /// Planned amount after confirmed invoice refinement (before payments).
    pub planned: WireMoney,
    /// Net applied payments minus confirmed reversals on the synced cut.
    pub paid: WireMoney,
    /// Remaining open amount (`planned - paid`).
    pub open: WireMoney,
    /// True when fully settled (`open == 0`) so it will not be re-planned.
    pub settled: bool,
}

/// Result of reconciling commitments, executions and reversals on one consistent slice.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconciledCommitments {
    /// Valuation date of the current slice.
    pub as_of_day: BusinessDate,
    /// Reporting currency shared by all items.
    pub currency: CurrencyCode,
    /// Net cash reduction already reflected in the synced opening balance.
    pub synced_opening_reduction: WireMoney,
    /// Per-obligation open balances after reconciliation.
    pub open_commitments: Vec<OpenCommitment>,
    /// Per-execution outcomes (including duplicates and review items).
    pub outcomes: Vec<FactOutcome>,
    /// Per-reversal outcomes.
    pub reversal_outcomes: Vec<ReversalOutcome>,
    /// True when at least one execution or reversal requires manual reconciliation.
    pub has_review_items: bool,
    /// Last confirmed calculation date returned when ambiguity or review items are present.
    pub last_confirmed_as_of_day: Option<BusinessDate>,
}

impl ReconciledCommitments {
    /// Emit remaining open obligations as forecast outflows (omitting fully settled items).
    ///
    /// Halts with `409 aifina.treasury.reconciliation_review_required` whenever unresolved
    /// conflicts or review items are present so unconfirmed balances never reach the forecast.
    pub fn to_outflows(&self) -> Result<Vec<ScheduledOutflow>, ProblemDetails> {
        if self.has_review_items {
            let detail = match self.last_confirmed_as_of_day {
                Some(day) => format!(
                    "Unresolved commitment reconciliation items; roll back to last confirmed calculation as of {day}"
                ),
                None => {
                    "Unresolved commitment reconciliation items; no confirmed calculation available"
                        .to_owned()
                }
            };
            return Err(ProblemDetails::from_code(
                "aifina.treasury.reconciliation_review_required",
                detail,
            )
            .with_status(409));
        }
        let mut out = Vec::new();
        for item in &self.open_commitments {
            if item.open.minor > 0 {
                out.push(ScheduledOutflow {
                    source_id: item.obligation_id.clone(),
                    due_day: item.due_day,
                    outstanding: Money::new(item.open.minor, self.currency).map_err(invalid)?,
                    kind: OutflowKind::Request(PaymentRequestState::ApprovedInCalendar),
                });
            }
        }
        Ok(out)
    }

    /// Verify and return the last confirmed reconciliation snapshot referenced by this result.
    pub fn rollback_to_confirmed<'a>(
        &self,
        confirmed: &'a ReconciledCommitments,
    ) -> Result<&'a ReconciledCommitments, ProblemDetails> {
        if confirmed.has_review_items {
            return Err(invalid("Fallback reconciliation snapshot is unconfirmed"));
        }
        if confirmed.currency != self.currency {
            return Err(invalid("Fallback reconciliation currency mismatch"));
        }
        let expected_day = self.last_confirmed_as_of_day.ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.reconciliation_review_required",
                "No confirmed reconciliation date is available for rollback",
            )
            .with_status(409)
        })?;
        if confirmed.as_of_day != expected_day {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.reconciliation_review_required",
                format!(
                    "Fallback snapshot date {} does not match last confirmed date {expected_day}",
                    confirmed.as_of_day
                ),
            )
            .with_status(409));
        }
        Ok(confirmed)
    }
}

fn access_denied(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", detail).with_status(403)
}

fn resolve_target(
    fact: &BankExecutionFact,
    by_obligation: &BTreeMap<PrefixedUlid, usize>,
    by_invoice: &BTreeMap<PrefixedUlid, Vec<usize>>,
    by_request: &BTreeMap<PrefixedUlid, Vec<usize>>,
) -> Result<Option<usize>, FactStatus> {
    let mut candidates = BTreeSet::new();
    let mut saw_any_link = false;

    if let Some(oid) = &fact.obligation_id {
        saw_any_link = true;
        match by_obligation.get(oid) {
            Some(&idx) => {
                candidates.insert(idx);
            }
            None => return Err(FactStatus::UnmatchedForReview),
        }
    }
    if let Some(iid) = &fact.invoice_id {
        saw_any_link = true;
        match by_invoice.get(iid) {
            Some(list) if list.len() == 1 => {
                candidates.insert(list[0]);
            }
            Some(_) => return Err(FactStatus::AmbiguousForReview),
            None => return Err(FactStatus::UnmatchedForReview),
        }
    }
    if let Some(rid) = &fact.request_id {
        saw_any_link = true;
        match by_request.get(rid) {
            Some(list) if list.len() == 1 => {
                candidates.insert(list[0]);
            }
            Some(_) => return Err(FactStatus::AmbiguousForReview),
            None => return Err(FactStatus::UnmatchedForReview),
        }
    }

    if !saw_any_link {
        return Ok(None);
    }
    if candidates.len() == 1 {
        Ok(candidates.into_iter().next())
    } else {
        Err(FactStatus::AmbiguousForReview)
    }
}

/// Access-checked wrapper around `reconcile_commitments` for organization-wide treasury reads.
pub fn reconcile_commitments_authorized(
    ctx: &TenantCtx,
    as_of_day: BusinessDate,
    currency: CurrencyCode,
    commitments: &[CommitmentRecord],
    facts: &[BankExecutionFact],
    reversals: &[ReversalFact],
    last_confirmed_as_of_day: Option<BusinessDate>,
) -> Result<ReconciledCommitments, ProblemDetails> {
    if ctx.visible_direction_ids != "*" || !ctx.read_sensitive {
        return Err(access_denied(
            "Commitment reconciliation requires full organization scope and sensitive read access",
        ));
    }
    reconcile_commitments(
        &ctx.org_id,
        as_of_day,
        currency,
        commitments,
        facts,
        reversals,
        last_confirmed_as_of_day,
    )
}

/// Reconcile recurring/budgeted commitments with bank executions and confirmed reversals.
///
/// Guarantees:
/// - Durable-link matching only: equal amount and date never merge distinct obligations.
/// - Single counting: linked invoices refine their commitment instead of adding a second outflow.
/// - Synced cut: facts/reversals ahead of the statement slice stay `PendingStatementSync`.
/// - Idempotency: duplicate `execution_id` / `reversal_id` are ignored without double effect.
/// - Fail-closed review: ambiguous, unmatched or overpaid items never mutate unrelated commitments.
pub fn reconcile_commitments(
    org_id: &OrgId,
    as_of_day: BusinessDate,
    currency: CurrencyCode,
    commitments: &[CommitmentRecord],
    facts: &[BankExecutionFact],
    reversals: &[ReversalFact],
    last_confirmed_as_of_day: Option<BusinessDate>,
) -> Result<ReconciledCommitments, ProblemDetails> {
    if let Some(confirmed_day) = last_confirmed_as_of_day
        && confirmed_day > as_of_day
    {
        return Err(invalid("last_confirmed_as_of_day cannot exceed as_of_day"));
    }
    let mut by_obligation = BTreeMap::new();
    let mut by_invoice: BTreeMap<PrefixedUlid, Vec<usize>> = BTreeMap::new();
    let mut by_request: BTreeMap<PrefixedUlid, Vec<usize>> = BTreeMap::new();
    let mut planned = Vec::with_capacity(commitments.len());
    let mut paid = vec![0_i128; commitments.len()];

    for (idx, record) in commitments.iter().enumerate() {
        if &record.org_id != org_id {
            return Err(access_denied("Commitment belongs to another organization"));
        }
        if record.currency != currency {
            return Err(invalid("Commitment currency mismatch"));
        }
        if record.budget_minor <= 0 {
            return Err(invalid("Commitment budget must be strictly positive"));
        }
        let refined = match record.linked_invoice_minor {
            Some(inv) if inv < 0 => {
                return Err(invalid("Linked invoice amount must be non-negative"));
            }
            Some(inv) => inv,
            None => record.budget_minor,
        };
        if by_obligation
            .insert(record.obligation_id.clone(), idx)
            .is_some()
        {
            return Err(invalid("Duplicate commitment obligationId"));
        }
        if let Some(iid) = &record.linked_invoice_id {
            by_invoice.entry(iid.clone()).or_default().push(idx);
        }
        if let Some(rid) = &record.linked_request_id {
            by_request.entry(rid.clone()).or_default().push(idx);
        }
        planned.push(i128::from(refined));
    }

    // Validate every fact and group by execution_id before mutating balances so
    // conflicts are detected deterministically regardless of input ordering.
    let mut fact_groups: BTreeMap<PrefixedUlid, Vec<(usize, &BankExecutionFact)>> = BTreeMap::new();
    for (idx, fact) in facts.iter().enumerate() {
        if &fact.org_id != org_id {
            return Err(access_denied(
                "Bank execution belongs to another organization",
            ));
        }
        if fact.amount.currency != currency {
            return Err(invalid("Bank execution currency mismatch"));
        }
        if fact.amount.minor <= 0 {
            return Err(invalid("Bank execution amount must be strictly positive"));
        }
        fact_groups
            .entry(fact.execution_id.clone())
            .or_default()
            .push((idx, fact));
    }

    let mut applied_by_execution: BTreeMap<PrefixedUlid, (usize, i128)> = BTreeMap::new();
    let mut outcomes: Vec<Option<FactOutcome>> = vec![None; facts.len()];
    let mut net_reduction = 0_i128;
    let mut has_review_items = false;

    for (exec_id, group) in fact_groups {
        let first = group[0].1;
        let payload_conflict = group.iter().any(|(_, f)| {
            f.org_id != first.org_id
                || f.obligation_id != first.obligation_id
                || f.invoice_id != first.invoice_id
                || f.request_id != first.request_id
                || f.amount != first.amount
                || f.booked_on != first.booked_on
        });
        if payload_conflict {
            has_review_items = true;
            for (idx, _) in group {
                outcomes[idx] = Some(FactOutcome {
                    execution_id: exec_id.clone(),
                    obligation_id: None,
                    status: FactStatus::AmbiguousForReview,
                    applied: WireMoney::new(0, currency),
                });
            }
            continue;
        }

        // Same payload observed before and after statement sync: prefer the synced observation
        // deterministically in either order; subsequent identical copies are DuplicateIgnored.
        let synced = group.iter().any(|(_, f)| f.statement_synced);
        let canonical_pos = group
            .iter()
            .position(|(_, f)| f.statement_synced == synced)
            .unwrap_or(0);
        let canonical_input_idx = group[canonical_pos].0;

        let (matched_obligation_id, status, applied_minor) = if first.booked_on > as_of_day {
            if synced {
                has_review_items = true;
            }
            let target_oid = resolve_target(first, &by_obligation, &by_invoice, &by_request)
                .ok()
                .flatten()
                .map(|t| commitments[t].obligation_id.clone());
            (target_oid, FactStatus::FutureDatedForReview, 0)
        } else {
            match resolve_target(first, &by_obligation, &by_invoice, &by_request) {
                Ok(Some(target)) => {
                    let oid = commitments[target].obligation_id.clone();
                    if !synced {
                        (Some(oid), FactStatus::PendingStatementSync, 0)
                    } else {
                        let open_now = planned[target] - paid[target];
                        let amount = i128::from(first.amount.minor);
                        if amount > open_now {
                            has_review_items = true;
                            (Some(oid), FactStatus::OverpaymentForReview, 0)
                        } else {
                            paid[target] += amount;
                            net_reduction += amount;
                            applied_by_execution.insert(exec_id.clone(), (target, amount));
                            (Some(oid), FactStatus::Applied, first.amount.minor)
                        }
                    }
                }
                Ok(None) => {
                    has_review_items = true;
                    (None, FactStatus::UnmatchedForReview, 0)
                }
                Err(err_status) => {
                    has_review_items = true;
                    (None, err_status, 0)
                }
            }
        };

        for (pos, (idx, _)) in group.into_iter().enumerate() {
            if idx == canonical_input_idx {
                outcomes[idx] = Some(FactOutcome {
                    execution_id: exec_id.clone(),
                    obligation_id: matched_obligation_id.clone(),
                    status,
                    applied: WireMoney::new(applied_minor, currency),
                });
            } else {
                let _ = pos;
                outcomes[idx] = Some(FactOutcome {
                    execution_id: exec_id.clone(),
                    obligation_id: matched_obligation_id.clone(),
                    status: FactStatus::DuplicateIgnored,
                    applied: WireMoney::new(0, currency),
                });
            }
        }
    }
    let outcomes: Vec<FactOutcome> = outcomes
        .into_iter()
        .map(|o| o.ok_or_else(|| invalid("Missing execution reconciliation outcome")))
        .collect::<Result<_, _>>()?;

    let mut reversal_groups: BTreeMap<PrefixedUlid, Vec<(usize, &ReversalFact)>> = BTreeMap::new();
    for (idx, rev) in reversals.iter().enumerate() {
        if &rev.org_id != org_id {
            return Err(access_denied("Reversal belongs to another organization"));
        }
        if rev.amount.currency != currency {
            return Err(invalid("Reversal currency mismatch"));
        }
        if rev.amount.minor <= 0 {
            return Err(invalid("Reversal amount must be strictly positive"));
        }
        reversal_groups
            .entry(rev.reversal_id.clone())
            .or_default()
            .push((idx, rev));
    }

    let mut restored_by_execution: BTreeMap<PrefixedUlid, i128> = BTreeMap::new();
    let mut reversal_outcomes: Vec<Option<ReversalOutcome>> = vec![None; reversals.len()];

    for (rev_id, group) in reversal_groups {
        let first = group[0].1;
        let payload_conflict = group.iter().any(|(_, r)| {
            r.org_id != first.org_id
                || r.execution_id != first.execution_id
                || r.amount != first.amount
                || r.confirmed != first.confirmed
        });
        if payload_conflict {
            has_review_items = true;
            for (idx, r) in group {
                reversal_outcomes[idx] = Some(ReversalOutcome {
                    reversal_id: rev_id.clone(),
                    execution_id: r.execution_id.clone(),
                    obligation_id: None,
                    status: ReversalStatus::AmbiguousForReview,
                    restored: WireMoney::new(0, currency),
                });
            }
            continue;
        }

        let synced = group.iter().any(|(_, r)| r.statement_synced);
        let canonical_pos = group
            .iter()
            .position(|(_, r)| r.statement_synced == synced)
            .unwrap_or(0);
        let canonical_input_idx = group[canonical_pos].0;

        let (matched_oid, status, restored_minor) = if !first.confirmed {
            (
                applied_by_execution
                    .get(&first.execution_id)
                    .map(|&(idx, _)| commitments[idx].obligation_id.clone()),
                ReversalStatus::UnconfirmedIgnored,
                0,
            )
        } else if let Some(&(target, applied_amount)) =
            applied_by_execution.get(&first.execution_id)
        {
            let oid = commitments[target].obligation_id.clone();
            if !synced {
                (Some(oid), ReversalStatus::PendingStatementSync, 0)
            } else {
                let already_restored = restored_by_execution
                    .get(&first.execution_id)
                    .copied()
                    .unwrap_or(0);
                let amount = i128::from(first.amount.minor);
                if already_restored + amount > applied_amount {
                    has_review_items = true;
                    (Some(oid), ReversalStatus::AmbiguousForReview, 0)
                } else {
                    paid[target] -= amount;
                    net_reduction -= amount;
                    restored_by_execution
                        .insert(first.execution_id.clone(), already_restored + amount);
                    (Some(oid), ReversalStatus::Restored, first.amount.minor)
                }
            }
        } else {
            has_review_items = true;
            (None, ReversalStatus::AmbiguousForReview, 0)
        };

        for (idx, _) in group {
            if idx == canonical_input_idx {
                reversal_outcomes[idx] = Some(ReversalOutcome {
                    reversal_id: rev_id.clone(),
                    execution_id: first.execution_id.clone(),
                    obligation_id: matched_oid.clone(),
                    status,
                    restored: WireMoney::new(restored_minor, currency),
                });
            } else {
                reversal_outcomes[idx] = Some(ReversalOutcome {
                    reversal_id: rev_id.clone(),
                    execution_id: first.execution_id.clone(),
                    obligation_id: matched_oid.clone(),
                    status: ReversalStatus::DuplicateIgnored,
                    restored: WireMoney::new(0, currency),
                });
            }
        }
    }
    let reversal_outcomes: Vec<ReversalOutcome> = reversal_outcomes
        .into_iter()
        .map(|o| o.ok_or_else(|| invalid("Missing reversal reconciliation outcome")))
        .collect::<Result<_, _>>()?;

    let wire = |n: i128| {
        Ok::<_, ProblemDetails>(WireMoney::new(i64::try_from(n).map_err(invalid)?, currency))
    };
    let mut open_commitments = Vec::with_capacity(commitments.len());
    for (idx, record) in commitments.iter().enumerate() {
        let open = planned[idx] - paid[idx];
        open_commitments.push(OpenCommitment {
            obligation_id: record.obligation_id.clone(),
            due_day: record.due_day,
            planned: wire(planned[idx])?,
            paid: wire(paid[idx])?,
            open: wire(open)?,
            settled: open == 0,
        });
    }

    Ok(ReconciledCommitments {
        as_of_day,
        currency,
        synced_opening_reduction: wire(net_reduction)?,
        open_commitments,
        outcomes,
        reversal_outcomes,
        has_review_items,
        last_confirmed_as_of_day: if has_review_items {
            last_confirmed_as_of_day
        } else {
            Some(as_of_day)
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        forecast::{
            CashGapForecastEngine, CashGapForecastQuery, ForecastInputs, free_cash_b0::CashPosition,
        },
        payment_calendar::AccountRestriction,
    };

    fn id(prefix: &str, n: u64) -> PrefixedUlid {
        PrefixedUlid::from_parts(prefix, 1, 0, n).expect("valid ulid")
    }

    fn rub(minor: i64) -> Money {
        Money::new(minor, CurrencyCode::RUB).expect("valid money")
    }

    fn project_with(
        org: &OrgId,
        as_of_day: BusinessDate,
        opening_minor: i64,
        reconciled: &ReconciledCommitments,
    ) -> i64 {
        let q = CashGapForecastQuery {
            as_of_day,
            horizon_days: 30,
            currency: CurrencyCode::RUB,
        };
        let inputs = ForecastInputs {
            org_id: org.clone(),
            as_of_day,
            accounts: vec![CashPosition {
                account_id: id("acc", 1),
                ledger_code: "51".into(),
                fin_cash_scope: true,
                restriction: AccountRestriction::Operating,
                balance: rub(opening_minor),
                frozen: rub(0),
            }],
            ens_credit: rub(0),
            outflows: reconciled.to_outflows().expect("outflows"),
            receivables: Vec::new(),
            acquiring: Default::default(),
            calendar: Default::default(),
            cover_options: Vec::new(),
        };
        CashGapForecastEngine::project(org, &q, &inputs)
            .expect("projection")
            .min_balance
            .p50
            .minor
    }

    #[test]
    fn e9_partial_and_full_rent_payments_keep_forecast_invariant_and_isolate_unrelated_rent() {
        let org = OrgId::from_parts(1, 0, 1);
        let as_of = BusinessDate::new(2026, 12, 21).expect("date");
        let due = BusinessDate::new(2026, 12, 28).expect("date");

        // Rent budget 180 000 linked to invoice 180 000 (not doubled!), plus supplier 360 000.
        let commitments = vec![
            CommitmentRecord {
                obligation_id: id("obl", 1),
                org_id: org.clone(),
                due_day: due,
                currency: CurrencyCode::RUB,
                budget_minor: 18_000_000,
                linked_invoice_id: Some(id("doc", 1)),
                linked_invoice_minor: Some(18_000_000),
                linked_request_id: Some(id("pay", 1)),
            },
            CommitmentRecord {
                obligation_id: id("obl", 2),
                org_id: org.clone(),
                due_day: due,
                currency: CurrencyCode::RUB,
                budget_minor: 36_000_000,
                linked_invoice_id: None,
                linked_invoice_minor: None,
                linked_request_id: None,
            },
        ];

        // Baseline before payments: 420 000 - (180 000 + 360 000) = -120 000.
        let base = reconcile_commitments(
            &org,
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &[],
            &[],
            Some(as_of),
        )
        .expect("baseline");
        assert_eq!(base.open_commitments[0].open.minor, 18_000_000);
        assert_eq!(base.open_commitments[1].open.minor, 36_000_000);
        assert_eq!(project_with(&org, as_of, 42_000_000, &base), -12_000_000);

        // Partial payment 70 000 on synced cut (E9-part): open rent 110 000, opening 350 000, min -120 000.
        let p1 = BankExecutionFact {
            execution_id: id("txn", 1),
            org_id: org.clone(),
            obligation_id: Some(id("obl", 1)),
            invoice_id: Some(id("doc", 1)),
            request_id: None,
            amount: rub(7_000_000),
            booked_on: as_of,
            statement_synced: true,
        };
        let part = reconcile_commitments(
            &org,
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &[p1.clone(), p1.clone()], // Replay must be ignored!
            &[],
            Some(as_of),
        )
        .expect("partial");
        assert_eq!(part.outcomes[0].status, FactStatus::Applied);
        assert_eq!(part.outcomes[1].status, FactStatus::DuplicateIgnored);
        assert_eq!(part.synced_opening_reduction.minor, 7_000_000);
        assert_eq!(part.open_commitments[0].open.minor, 11_000_000);
        assert_eq!(part.open_commitments[1].open.minor, 36_000_000);
        assert_eq!(
            project_with(
                &org,
                as_of,
                42_000_000 - part.synced_opening_reduction.minor,
                &part
            ),
            -12_000_000
        );

        // Final payment 110 000 on synced cut (E9-full): open rent 0, opening 240 000, min -120 000.
        let p2 = BankExecutionFact {
            execution_id: id("txn", 2),
            org_id: org.clone(),
            obligation_id: Some(id("obl", 1)),
            invoice_id: None,
            request_id: Some(id("pay", 1)),
            amount: rub(11_000_000),
            booked_on: as_of,
            statement_synced: true,
        };
        let full = reconcile_commitments(
            &org,
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &[p1, p2],
            &[],
            Some(as_of),
        )
        .expect("full");
        assert_eq!(full.synced_opening_reduction.minor, 18_000_000);
        assert_eq!(full.open_commitments[0].open.minor, 0);
        assert!(full.open_commitments[0].settled);
        assert_eq!(full.open_commitments[1].open.minor, 36_000_000);
        // Settled rent is omitted from outflows so it is never planned twice.
        assert_eq!(full.to_outflows().expect("outflows").len(), 1);
        assert_eq!(
            project_with(
                &org,
                as_of,
                42_000_000 - full.synced_opening_reduction.minor,
                &full
            ),
            -12_000_000
        );

        // Second unrelated rent with identical amount (180 000) and due date is NEVER merged.
        let mut with_second_rent = commitments;
        with_second_rent.push(CommitmentRecord {
            obligation_id: id("obl", 3),
            org_id: org.clone(),
            due_day: due,
            currency: CurrencyCode::RUB,
            budget_minor: 18_000_000,
            linked_invoice_id: Some(id("doc", 3)),
            linked_invoice_minor: Some(18_000_000),
            linked_request_id: None,
        });
        let p_full_1 = BankExecutionFact {
            execution_id: id("txn", 3),
            org_id: org.clone(),
            obligation_id: Some(id("obl", 1)),
            invoice_id: None,
            request_id: None,
            amount: rub(18_000_000),
            booked_on: as_of,
            statement_synced: true,
        };
        let two_rents = reconcile_commitments(
            &org,
            as_of,
            CurrencyCode::RUB,
            &with_second_rent,
            &[p_full_1],
            &[],
            Some(as_of),
        )
        .expect("two rents");
        assert_eq!(two_rents.open_commitments[0].open.minor, 0);
        assert_eq!(two_rents.open_commitments[2].open.minor, 18_000_000);
    }

    #[test]
    fn ambiguous_unmatched_unsynced_reversals_and_foreign_org_fail_closed() {
        let org = OrgId::from_parts(1, 0, 1);
        let as_of = BusinessDate::new(2026, 12, 21).expect("date");
        let last_confirmed = BusinessDate::new(2026, 12, 20).expect("date");
        let due = BusinessDate::new(2026, 12, 28).expect("date");

        let commitments = vec![
            CommitmentRecord {
                obligation_id: id("obl", 1),
                org_id: org.clone(),
                due_day: due,
                currency: CurrencyCode::RUB,
                budget_minor: 18_000_000,
                linked_invoice_id: Some(id("doc", 1)),
                linked_invoice_minor: None,
                linked_request_id: None,
            },
            CommitmentRecord {
                obligation_id: id("obl", 2),
                org_id: org.clone(),
                due_day: due,
                currency: CurrencyCode::RUB,
                budget_minor: 18_000_000,
                linked_invoice_id: Some(id("doc", 2)),
                linked_invoice_minor: None,
                linked_request_id: None,
            },
        ];

        let facts = vec![
            // No durable link despite exact amount and current value date -> UnmatchedForReview.
            BankExecutionFact {
                execution_id: id("txn", 10),
                org_id: org.clone(),
                obligation_id: None,
                invoice_id: None,
                request_id: None,
                amount: rub(18_000_000),
                booked_on: as_of,
                statement_synced: true,
            },
            // Conflicting durable links (obl_1 vs doc_2) -> AmbiguousForReview.
            BankExecutionFact {
                execution_id: id("txn", 11),
                org_id: org.clone(),
                obligation_id: Some(id("obl", 1)),
                invoice_id: Some(id("doc", 2)),
                request_id: None,
                amount: rub(18_000_000),
                booked_on: as_of,
                statement_synced: true,
            },
            // Fact arrived before statement cut -> PendingStatementSync.
            BankExecutionFact {
                execution_id: id("txn", 12),
                org_id: org.clone(),
                obligation_id: Some(id("obl", 1)),
                invoice_id: None,
                request_id: None,
                amount: rub(7_000_000),
                booked_on: as_of,
                statement_synced: false,
            },
            // Valid synced payment of 70 000 on obl_1.
            BankExecutionFact {
                execution_id: id("txn", 13),
                org_id: org.clone(),
                obligation_id: Some(id("obl", 1)),
                invoice_id: None,
                request_id: None,
                amount: rub(7_000_000),
                booked_on: as_of,
                statement_synced: true,
            },
        ];
        let reversals = vec![
            // Unconfirmed reversal cannot restore open balance.
            ReversalFact {
                reversal_id: id("rev", 1),
                org_id: org.clone(),
                execution_id: id("txn", 13),
                amount: rub(7_000_000),
                confirmed: false,
                statement_synced: true,
            },
            // Confirmed synced reversal restores 70 000.
            ReversalFact {
                reversal_id: id("rev", 2),
                org_id: org.clone(),
                execution_id: id("txn", 13),
                amount: rub(7_000_000),
                confirmed: true,
                statement_synced: true,
            },
            // Replay is ignored.
            ReversalFact {
                reversal_id: id("rev", 2),
                org_id: org.clone(),
                execution_id: id("txn", 13),
                amount: rub(7_000_000),
                confirmed: true,
                statement_synced: true,
            },
        ];

        let res = reconcile_commitments(
            &org,
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &facts,
            &reversals,
            Some(last_confirmed),
        )
        .expect("reconciliation");
        assert!(res.has_review_items);
        assert_eq!(res.last_confirmed_as_of_day, Some(last_confirmed));
        assert_eq!(res.outcomes[0].status, FactStatus::UnmatchedForReview);
        assert_eq!(res.outcomes[1].status, FactStatus::AmbiguousForReview);
        assert_eq!(res.outcomes[2].status, FactStatus::PendingStatementSync);
        assert_eq!(res.outcomes[3].status, FactStatus::Applied);
        assert_eq!(
            res.reversal_outcomes[0].status,
            ReversalStatus::UnconfirmedIgnored
        );
        assert_eq!(res.reversal_outcomes[1].status, ReversalStatus::Restored);
        assert_eq!(
            res.reversal_outcomes[2].status,
            ReversalStatus::DuplicateIgnored
        );
        assert_eq!(res.synced_opening_reduction.minor, 0);
        assert_eq!(res.open_commitments[0].open.minor, 18_000_000);
        assert_eq!(res.open_commitments[1].open.minor, 18_000_000);

        // Foreign organization fails closed with 403.
        let foreign_err = reconcile_commitments(
            &OrgId::from_parts(1, 0, 99),
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &[],
            &[],
            Some(last_confirmed),
        )
        .expect_err("foreign org rejected");
        assert_eq!(foreign_err.status, 403);
        assert_eq!(foreign_err.code, "aifina.authz.access_denied");
    }

    #[test]
    fn conflicting_ids_future_dates_sync_replay_and_confirmed_rollback_are_order_independent() {
        let org = OrgId::from_parts(1, 0, 1);
        let confirmed_day = BusinessDate::new(2026, 12, 20).expect("date");
        let as_of = BusinessDate::new(2026, 12, 21).expect("date");
        let due = BusinessDate::new(2026, 12, 28).expect("date");

        let commitments = vec![CommitmentRecord {
            obligation_id: id("obl", 1),
            org_id: org.clone(),
            due_day: due,
            currency: CurrencyCode::RUB,
            budget_minor: 18_000_000,
            linked_invoice_id: Some(id("doc", 1)),
            linked_invoice_minor: Some(18_000_000),
            linked_request_id: None,
        }];
        let baseline_confirmed = reconcile_commitments(
            &org,
            confirmed_day,
            CurrencyCode::RUB,
            &commitments,
            &[],
            &[],
            None,
        )
        .expect("confirmed baseline");
        assert!(!baseline_confirmed.has_review_items);
        assert_eq!(
            baseline_confirmed.last_confirmed_as_of_day,
            Some(confirmed_day)
        );

        // 1. Same execution_id with conflicting amounts (70k vs 110k) in BOTH orders.
        let f_70 = BankExecutionFact {
            execution_id: id("txn", 50),
            org_id: org.clone(),
            obligation_id: Some(id("obl", 1)),
            invoice_id: None,
            request_id: None,
            amount: rub(7_000_000),
            booked_on: as_of,
            statement_synced: true,
        };
        let f_110 = BankExecutionFact {
            amount: rub(11_000_000),
            ..f_70.clone()
        };
        for pair in [[f_70.clone(), f_110.clone()], [f_110.clone(), f_70.clone()]] {
            let res = reconcile_commitments(
                &org,
                as_of,
                CurrencyCode::RUB,
                &commitments,
                &pair,
                &[],
                Some(confirmed_day),
            )
            .expect("conflict result");
            assert!(res.has_review_items);
            assert_eq!(res.synced_opening_reduction.minor, 0);
            assert_eq!(res.open_commitments[0].open.minor, 18_000_000);
            assert!(
                res.outcomes
                    .iter()
                    .all(|o| o.status == FactStatus::AmbiguousForReview && o.applied.minor == 0)
            );
            let err = res
                .to_outflows()
                .err()
                .expect("unconfirmed output must halt");
            assert_eq!(err.status, 409);
            assert_eq!(err.code, "aifina.treasury.reconciliation_review_required");
            assert!(err.detail.contains("2026-12-20"));
            let recovered = res
                .rollback_to_confirmed(&baseline_confirmed)
                .expect("rollback to confirmed");
            assert_eq!(recovered.as_of_day, confirmed_day);
            assert_eq!(recovered.to_outflows().expect("outflows").len(), 1);
        }

        // 2. Conflicting link on the same execution_id.
        let f_link_conflict = BankExecutionFact {
            obligation_id: Some(id("obl", 2)),
            ..f_70.clone()
        };
        let link_res = reconcile_commitments(
            &org,
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &[f_70.clone(), f_link_conflict],
            &[],
            Some(confirmed_day),
        )
        .expect("link conflict");
        assert!(link_res.has_review_items);
        assert_eq!(link_res.synced_opening_reduction.minor, 0);

        // 3. Same payload replayed after statement sync catches up: applied once in BOTH orders.
        let f_unsynced = BankExecutionFact {
            statement_synced: false,
            ..f_70.clone()
        };
        for pair in [
            [f_unsynced.clone(), f_70.clone()],
            [f_70.clone(), f_unsynced],
        ] {
            let res = reconcile_commitments(
                &org,
                as_of,
                CurrencyCode::RUB,
                &commitments,
                &pair,
                &[],
                Some(confirmed_day),
            )
            .expect("sync replay");
            assert!(!res.has_review_items);
            assert_eq!(res.synced_opening_reduction.minor, 7_000_000);
            assert_eq!(res.open_commitments[0].open.minor, 11_000_000);
            assert_eq!(res.last_confirmed_as_of_day, Some(as_of));
        }

        // 4. Conflicting reversal_id (confirmed false vs true, and different amounts) fails closed.
        let r_ok = ReversalFact {
            reversal_id: id("rev", 9),
            org_id: org.clone(),
            execution_id: id("txn", 50),
            amount: rub(7_000_000),
            confirmed: true,
            statement_synced: true,
        };
        let r_unconf = ReversalFact {
            confirmed: false,
            ..r_ok.clone()
        };
        let r_diff_amt = ReversalFact {
            amount: rub(5_000_000),
            ..r_ok.clone()
        };
        for rev_pair in [[r_ok.clone(), r_unconf], [r_ok.clone(), r_diff_amt]] {
            let res = reconcile_commitments(
                &org,
                as_of,
                CurrencyCode::RUB,
                &commitments,
                std::slice::from_ref(&f_70),
                &rev_pair,
                Some(confirmed_day),
            )
            .expect("reversal conflict");
            assert!(res.has_review_items);
            assert_eq!(res.synced_opening_reduction.minor, 7_000_000);
            assert!(
                res.reversal_outcomes
                    .iter()
                    .all(|r| r.status == ReversalStatus::AmbiguousForReview)
            );
            assert_eq!(
                res.to_outflows()
                    .err()
                    .expect("halt on reversal conflict")
                    .status,
                409
            );
        }

        // 5. Future-dated execution (booked_on = Dec 28 > as_of = Dec 21) with statement_synced=true
        // never reduces the current plan and halts unconfirmed output.
        let f_future = BankExecutionFact {
            execution_id: id("txn", 60),
            booked_on: due,
            ..f_70.clone()
        };
        let future_res = reconcile_commitments(
            &org,
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &[f_future],
            &[],
            Some(confirmed_day),
        )
        .expect("future payment");
        assert!(future_res.has_review_items);
        assert_eq!(
            future_res.outcomes[0].status,
            FactStatus::FutureDatedForReview
        );
        assert_eq!(future_res.synced_opening_reduction.minor, 0);
        assert_eq!(future_res.open_commitments[0].open.minor, 18_000_000);
        assert_eq!(
            future_res.to_outflows().err().expect("future halts").status,
            409
        );

        // 6. Future last_confirmed_as_of_day fails validation (422).
        let bad_date = reconcile_commitments(
            &org,
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &[],
            &[],
            Some(due),
        )
        .expect_err("future confirmed date rejected");
        assert_eq!(bad_date.status, 422);

        // 7. Restricted role (missing read_sensitive or partial scope) fails closed (403).
        let restricted = TenantCtx {
            org_id: org,
            actor_id: aifina_core::ActorId::from_parts(1, 0, 2),
            actor_kind: aifina_core::ActorKind::Human,
            tenant_id: aifina_core::TenantId::from_parts(1, 0, 3),
            session_id: aifina_core::SessionId::from_parts(1, 0, 4),
            active_role_id: "limited".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: aifina_core::CommandReceiptId::generate(),
            visible_direction_ids: "dir_a".to_owned(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let role_err = reconcile_commitments_authorized(
            &restricted,
            as_of,
            CurrencyCode::RUB,
            &commitments,
            &[],
            &[],
            Some(confirmed_day),
        )
        .expect_err("restricted role rejected");
        assert_eq!(role_err.status, 403);
    }
}
