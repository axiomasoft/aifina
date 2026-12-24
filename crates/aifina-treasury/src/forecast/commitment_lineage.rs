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
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, WireMoney,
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
    pub fn to_outflows(&self) -> Result<Vec<ScheduledOutflow>, ProblemDetails> {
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

    let mut seen_executions: BTreeSet<PrefixedUlid> = BTreeSet::new();
    let mut applied_by_execution: BTreeMap<PrefixedUlid, (usize, i128)> = BTreeMap::new();
    let mut outcomes = Vec::with_capacity(facts.len());
    let mut net_reduction = 0_i128;
    let mut has_review_items = false;

    for fact in facts {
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
        if !seen_executions.insert(fact.execution_id.clone()) {
            outcomes.push(FactOutcome {
                execution_id: fact.execution_id.clone(),
                obligation_id: applied_by_execution
                    .get(&fact.execution_id)
                    .map(|&(idx, _)| commitments[idx].obligation_id.clone()),
                status: FactStatus::DuplicateIgnored,
                applied: WireMoney::new(0, currency),
            });
            continue;
        }

        let target = match resolve_target(fact, &by_obligation, &by_invoice, &by_request) {
            Ok(Some(idx)) => idx,
            Ok(None) => {
                has_review_items = true;
                outcomes.push(FactOutcome {
                    execution_id: fact.execution_id.clone(),
                    obligation_id: None,
                    status: FactStatus::UnmatchedForReview,
                    applied: WireMoney::new(0, currency),
                });
                continue;
            }
            Err(status) => {
                has_review_items = true;
                outcomes.push(FactOutcome {
                    execution_id: fact.execution_id.clone(),
                    obligation_id: None,
                    status,
                    applied: WireMoney::new(0, currency),
                });
                continue;
            }
        };

        if !fact.statement_synced {
            outcomes.push(FactOutcome {
                execution_id: fact.execution_id.clone(),
                obligation_id: Some(commitments[target].obligation_id.clone()),
                status: FactStatus::PendingStatementSync,
                applied: WireMoney::new(0, currency),
            });
            continue;
        }

        let open_now = planned[target] - paid[target];
        let amount = i128::from(fact.amount.minor);
        if amount > open_now {
            has_review_items = true;
            outcomes.push(FactOutcome {
                execution_id: fact.execution_id.clone(),
                obligation_id: Some(commitments[target].obligation_id.clone()),
                status: FactStatus::OverpaymentForReview,
                applied: WireMoney::new(0, currency),
            });
            continue;
        }

        paid[target] += amount;
        net_reduction += amount;
        applied_by_execution.insert(fact.execution_id.clone(), (target, amount));
        outcomes.push(FactOutcome {
            execution_id: fact.execution_id.clone(),
            obligation_id: Some(commitments[target].obligation_id.clone()),
            status: FactStatus::Applied,
            applied: WireMoney::new(fact.amount.minor, currency),
        });
    }

    let mut seen_reversals: BTreeSet<PrefixedUlid> = BTreeSet::new();
    let mut restored_by_execution: BTreeMap<PrefixedUlid, i128> = BTreeMap::new();
    let mut reversal_outcomes = Vec::with_capacity(reversals.len());

    for rev in reversals {
        if &rev.org_id != org_id {
            return Err(access_denied("Reversal belongs to another organization"));
        }
        if rev.amount.currency != currency {
            return Err(invalid("Reversal currency mismatch"));
        }
        if rev.amount.minor <= 0 {
            return Err(invalid("Reversal amount must be strictly positive"));
        }
        if !seen_reversals.insert(rev.reversal_id.clone()) {
            reversal_outcomes.push(ReversalOutcome {
                reversal_id: rev.reversal_id.clone(),
                execution_id: rev.execution_id.clone(),
                obligation_id: applied_by_execution
                    .get(&rev.execution_id)
                    .map(|&(idx, _)| commitments[idx].obligation_id.clone()),
                status: ReversalStatus::DuplicateIgnored,
                restored: WireMoney::new(0, currency),
            });
            continue;
        }
        if !rev.confirmed {
            reversal_outcomes.push(ReversalOutcome {
                reversal_id: rev.reversal_id.clone(),
                execution_id: rev.execution_id.clone(),
                obligation_id: applied_by_execution
                    .get(&rev.execution_id)
                    .map(|&(idx, _)| commitments[idx].obligation_id.clone()),
                status: ReversalStatus::UnconfirmedIgnored,
                restored: WireMoney::new(0, currency),
            });
            continue;
        }
        let Some(&(target, applied_amount)) = applied_by_execution.get(&rev.execution_id) else {
            has_review_items = true;
            reversal_outcomes.push(ReversalOutcome {
                reversal_id: rev.reversal_id.clone(),
                execution_id: rev.execution_id.clone(),
                obligation_id: None,
                status: ReversalStatus::AmbiguousForReview,
                restored: WireMoney::new(0, currency),
            });
            continue;
        };
        if !rev.statement_synced {
            reversal_outcomes.push(ReversalOutcome {
                reversal_id: rev.reversal_id.clone(),
                execution_id: rev.execution_id.clone(),
                obligation_id: Some(commitments[target].obligation_id.clone()),
                status: ReversalStatus::PendingStatementSync,
                restored: WireMoney::new(0, currency),
            });
            continue;
        }
        let already_restored = restored_by_execution
            .get(&rev.execution_id)
            .copied()
            .unwrap_or(0);
        let amount = i128::from(rev.amount.minor);
        if already_restored + amount > applied_amount {
            has_review_items = true;
            reversal_outcomes.push(ReversalOutcome {
                reversal_id: rev.reversal_id.clone(),
                execution_id: rev.execution_id.clone(),
                obligation_id: Some(commitments[target].obligation_id.clone()),
                status: ReversalStatus::AmbiguousForReview,
                restored: WireMoney::new(0, currency),
            });
            continue;
        }
        paid[target] -= amount;
        net_reduction -= amount;
        restored_by_execution.insert(rev.execution_id.clone(), already_restored + amount);
        reversal_outcomes.push(ReversalOutcome {
            reversal_id: rev.reversal_id.clone(),
            execution_id: rev.execution_id.clone(),
            obligation_id: Some(commitments[target].obligation_id.clone()),
            status: ReversalStatus::Restored,
            restored: WireMoney::new(rev.amount.minor, currency),
        });
    }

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
        last_confirmed_as_of_day,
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
            // No durable link despite exact amount and date -> UnmatchedForReview.
            BankExecutionFact {
                execution_id: id("txn", 10),
                org_id: org.clone(),
                obligation_id: None,
                invoice_id: None,
                request_id: None,
                amount: rub(18_000_000),
                booked_on: due,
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
}
