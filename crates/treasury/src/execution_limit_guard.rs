//! Execution-limit reservation and handoff outcome guard (B42a: Z134, Z135, Z137).
//!
//! Keeps execution-stage budget reservations strictly separate from request-stage reserves,
//! binds every reservation to `(order_id, order_version, attempt_key, intent_digest)`,
//! blocks non-human handoff and duplicate reservations while delivery outcome is unknown,
//! and releases unused execution reserve exactly once only after verified terminal rejection.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{ActorId, ActorKind, Money, PaymentId, PrefixedUlid, ProblemDetails};
use aifina_ports::BankStatementEntryStatus;
use serde::{Deserialize, Serialize};

use crate::{
    bdds_guard::{Reservation, invalid},
    budget_limits::BudgetLimitPool,
};

/// Lifecycle state of an execution-limit handoff reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HandoffOutcome {
    /// Execution limit reserved locally; unsigned draft not yet confirmed queued.
    ReservedForHandoff,
    /// Blocked by execution-stage `BlockingEscalate`; no reserve taken and no job created.
    EscalatedBlocking,
    /// Confirmed queued with an external job ID; awaiting final bank answer.
    Queued,
    /// Part of the reservation was settled by a confirmed bank debit; remainder stays open.
    PartiallySettled,
    /// Full reservation amount was settled by confirmed bank debit(s).
    Settled,
    /// Queue response dropped or permit expired after reservation; reserve remains locked.
    UnknownOutcome,
    /// Verified final bank rejection; unused execution reserve released exactly once.
    TerminalRejected,
    /// Unused reserve cancelled prior to any queue submission.
    CancelledBeforeHandoff,
}

/// Request to reserve execution limit before handing an unsigned draft to the bank queue.
#[derive(Clone, Debug)]
pub struct HandoffRequest {
    /// Caller idempotency/attempt key scoped to the budget line.
    pub attempt_key: String,
    /// Canonical SHA-256 digest of the handoff intent (`sha256:...`).
    pub intent_digest: String,
    /// Target payment order ID.
    pub order_id: PaymentId,
    /// Immutable payment order version bound to the execution reserve.
    pub order_version: i64,
    /// Actor submitting the handoff request.
    pub actor_id: ActorId,
    /// Actor kind; only `ActorKind::Human` may initiate handoff.
    pub actor_kind: ActorKind,
    /// Authorization policy epoch observed at submission.
    pub policy_epoch: u64,
    /// Requested payment amount in minor units.
    pub amount: Money,
    /// Permit expiration timestamp in Unix milliseconds.
    pub expires_at_ms: i64,
}

/// Recorded execution-limit handoff decision and reconciliation state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRecord {
    /// Stable attempt key.
    pub attempt_key: String,
    /// Intent digest bound to `attempt_key`.
    pub intent_digest: String,
    /// Bound payment order ID.
    pub order_id: PaymentId,
    /// Bound payment order version.
    pub order_version: i64,
    /// Physical actor recorded for this attempt.
    pub actor_id: ActorId,
    /// Authorization policy epoch.
    pub policy_epoch: u64,
    /// Requested amount.
    pub amount: Money,
    /// Calculated overrun above execution limit (zero when within limit).
    pub overrun: Money,
    /// Reserve delta applied by this attempt (zero on escalation or after release).
    pub reserved_delta: Money,
    /// Current handoff outcome.
    pub outcome: HandoffOutcome,
    /// External bank queue job ID once confirmed queued.
    pub job_id: Option<String>,
    /// Reason recorded on unknown outcome, cancellation, or terminal rejection.
    pub reason: Option<String>,
    /// True whenever outcome is unknown and reconciliation is mandatory before retry/cancel.
    pub reconcile_required: bool,
}

/// Receipt returned when applying (or replaying) a bank debit settlement across both reserves.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementReceipt {
    /// Attempt key whose reservation was settled.
    pub attempt_key: String,
    /// Bank statement row ID consumed by this settlement.
    pub statement_row_id: PrefixedUlid,
    /// True when the same settled debit was replayed with zero balance changes.
    pub replayed: bool,
    /// Settled debit amount in minor units.
    pub amount: Money,
    /// Remaining open amount on this handoff attempt.
    pub open_amount: Money,
    /// Total request-stage reserve after this operation.
    pub request_reserved_after: Money,
    /// Total execution-stage reserve after this operation.
    pub execution_reserved_after: Money,
    /// Total executed amount after this operation.
    pub executed_after: Money,
    /// Resulting handoff outcome.
    pub outcome: HandoffOutcome,
}

/// Guards execution-limit reservations and handoff transitions on top of [`BudgetLimitPool`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecutionLimitGuard {
    pool: BudgetLimitPool,
    records: BTreeMap<String, HandoffRecord>,
    active_by_order: BTreeMap<String, String>,
    settled_by_attempt: BTreeMap<String, Money>,
    debit_allocations: BTreeMap<String, (String, Money)>,
}

impl ExecutionLimitGuard {
    /// Wrap a configured [`BudgetLimitPool`].
    pub fn new(pool: BudgetLimitPool) -> Self {
        Self {
            pool,
            records: BTreeMap::new(),
            active_by_order: BTreeMap::new(),
            settled_by_attempt: BTreeMap::new(),
            debit_allocations: BTreeMap::new(),
        }
    }

    /// Borrow the underlying budget pool.
    pub fn pool(&self) -> &BudgetLimitPool {
        &self.pool
    }

    /// Release request-stage reserve when an approved payment request is confirmed cancelled.
    pub fn release_cancelled_request(&mut self, amount: Money) -> Result<(), ProblemDetails> {
        self.pool.rollback_request(amount)
    }

    /// Return `(request_reserved, request_limit, execution_reserved, executed, execution_limit)`.
    pub fn balances(&self) -> (Money, Money, Money, Money, Money) {
        let (req_res, req_lim) = self.pool.request_balances();
        let (exec_res, executed, exec_lim) = self.pool.execution_balances();
        (req_res, req_lim, exec_res, executed, exec_lim)
    }

    /// Return all recorded handoff attempts ordered by attempt key.
    pub fn history(&self) -> Vec<&HandoffRecord> {
        self.records.values().collect()
    }

    /// Reserve execution limit before handing an unsigned draft to the bank queue.
    pub fn authorize_handoff(
        &mut self,
        req: HandoffRequest,
        now_ms: i64,
    ) -> Result<HandoffRecord, ProblemDetails> {
        if req.attempt_key.trim().is_empty() || req.intent_digest.trim().is_empty() {
            return Err(invalid("Attempt key and intent digest must not be empty"));
        }
        if req.order_version < 1 {
            return Err(invalid("Order version must be positive"));
        }
        if let Some(existing) = self.records.get(&req.attempt_key) {
            if existing.intent_digest != req.intent_digest {
                return Err(ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "Attempt key was already used with a different handoff payload",
                )
                .with_status(409));
            }
            return Ok(existing.clone());
        }
        if req.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "aifina.auth.human_actor_required",
                "Only a human actor may authorize bank draft handoff",
            )
            .with_status(403));
        }
        let order_key = req.order_id.to_string();
        if let Some(active_attempt) = self.active_by_order.get(&order_key) {
            let outcome = self.records.get(active_attempt).map(|r| r.outcome);
            let (code, detail) = match outcome {
                Some(HandoffOutcome::UnknownOutcome | HandoffOutcome::Queued) => (
                    "aifina.treasury.handoff_outcome_unknown",
                    "Previous handoff outcome is unknown or in flight; reconcile before retrying",
                ),
                _ => (
                    "aifina.treasury.handoff_already_reserved",
                    "Order already holds an active execution reservation",
                ),
            };
            return Err(ProblemDetails::from_code(code, detail).with_status(409));
        }
        if req.expires_at_ms <= now_ms {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_permit_expired",
                "Handoff authorization permit expired before reservation",
            )
            .with_status(409));
        }
        let overrun = self.pool.execution_overrun(req.amount)?;
        let zero = Money::new(0, req.amount.currency).map_err(invalid)?;
        let decision = self.pool.reserve_execution(req.amount)?;
        let (outcome, reserved_delta, reason) = if decision == Reservation::EscalatedCfo {
            (
                HandoffOutcome::EscalatedBlocking,
                zero,
                Some("execution_limit_exceeded".to_owned()),
            )
        } else {
            let warn = (decision == Reservation::Signalled)
                .then(|| "execution_limit_overrun_signalled".to_owned());
            (HandoffOutcome::ReservedForHandoff, req.amount, warn)
        };
        let record = HandoffRecord {
            attempt_key: req.attempt_key.clone(),
            intent_digest: req.intent_digest,
            order_id: req.order_id,
            order_version: req.order_version,
            actor_id: req.actor_id,
            policy_epoch: req.policy_epoch,
            amount: req.amount,
            overrun,
            reserved_delta,
            outcome,
            job_id: None,
            reason,
            reconcile_required: false,
        };
        if outcome == HandoffOutcome::ReservedForHandoff {
            self.active_by_order
                .insert(order_key, req.attempt_key.clone());
        }
        self.records.insert(req.attempt_key, record.clone());
        Ok(record)
    }

    /// Record confirmed queue admission and job ID for an active reservation.
    pub fn record_queued(
        &mut self,
        attempt_key: &str,
        job_id: impl Into<String>,
    ) -> Result<HandoffRecord, ProblemDetails> {
        let job_id = job_id.into();
        let rec = self.records.get_mut(attempt_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown attempt key")
                .with_status(404)
        })?;
        if rec.outcome == HandoffOutcome::Queued && rec.job_id.as_deref() == Some(&job_id) {
            return Ok(rec.clone());
        }
        if !matches!(
            rec.outcome,
            HandoffOutcome::ReservedForHandoff | HandoffOutcome::UnknownOutcome
        ) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_state_conflict",
                "Cannot mark handoff queued from its current state",
            )
            .with_status(409));
        }
        rec.outcome = HandoffOutcome::Queued;
        rec.job_id = Some(job_id);
        rec.reconcile_required = false;
        Ok(rec.clone())
    }

    /// Transition an active or queued handoff to `UnknownOutcome` (e.g. dropped response or expired permit).
    /// Reserve stays held; cancellation and second handoff are blocked until reconciled.
    pub fn mark_outcome_unknown(
        &mut self,
        attempt_key: &str,
        reason: impl Into<String>,
    ) -> Result<HandoffRecord, ProblemDetails> {
        let rec = self.records.get_mut(attempt_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown attempt key")
                .with_status(404)
        })?;
        if !matches!(
            rec.outcome,
            HandoffOutcome::ReservedForHandoff
                | HandoffOutcome::Queued
                | HandoffOutcome::UnknownOutcome
        ) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_state_conflict",
                "Cannot mark terminal handoff outcome unknown",
            )
            .with_status(409));
        }
        rec.outcome = HandoffOutcome::UnknownOutcome;
        rec.reason = Some(reason.into());
        rec.reconcile_required = true;
        Ok(rec.clone())
    }

    /// Cancel an execution reservation only when it was never submitted and outcome is NOT unknown.
    pub fn cancel_before_handoff(
        &mut self,
        attempt_key: &str,
        reason: impl Into<String>,
    ) -> Result<HandoffRecord, ProblemDetails> {
        let rec = self.records.get(attempt_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown attempt key")
                .with_status(404)
        })?;
        if rec.outcome != HandoffOutcome::ReservedForHandoff {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_outcome_unknown",
                "Cannot cancel when delivery may have started or outcome is unknown",
            )
            .with_status(409));
        }
        let amount = rec.amount;
        let order_key = rec.order_id.to_string();
        self.pool.rollback_execution(amount)?;
        self.active_by_order.remove(&order_key);
        let rec = self.records.get_mut(attempt_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown attempt key")
                .with_status(404)
        })?;
        rec.outcome = HandoffOutcome::CancelledBeforeHandoff;
        rec.reserved_delta = Money::new(0, amount.currency).map_err(invalid)?;
        rec.reason = Some(reason.into());
        rec.reconcile_required = false;
        Ok(rec.clone())
    }

    /// Roll back a newly taken execution reservation when persistence or queue admission failed
    /// before any durable job was created, allowing a clean retry with the same attempt key.
    pub fn rollback_failed_reservation(
        &mut self,
        attempt_key: &str,
        reason: impl Into<String>,
    ) -> Result<HandoffRecord, ProblemDetails> {
        let rec = self.cancel_before_handoff(attempt_key, reason)?;
        self.records.remove(attempt_key);
        Ok(rec)
    }

    /// Release unused execution reserve exactly once after a verified terminal bank rejection.
    /// Leaves request-stage reserve untouched for a separate decision.
    pub fn release_after_confirmed_rejection(
        &mut self,
        attempt_key: &str,
        reason: impl Into<String>,
    ) -> Result<HandoffRecord, ProblemDetails> {
        let reason = reason.into();
        let rec = self.records.get(attempt_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown attempt key")
                .with_status(404)
        })?;
        if rec.outcome == HandoffOutcome::TerminalRejected {
            // Idempotent replay: never release execution reserve twice.
            return Ok(rec.clone());
        }
        if !matches!(
            rec.outcome,
            HandoffOutcome::ReservedForHandoff
                | HandoffOutcome::Queued
                | HandoffOutcome::UnknownOutcome
        ) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_state_conflict",
                "Execution reserve cannot be released from its current state",
            )
            .with_status(409));
        }
        let amount = rec.amount;
        let order_key = rec.order_id.to_string();
        self.pool.rollback_execution(amount)?;
        self.active_by_order.remove(&order_key);
        let rec = self.records.get_mut(attempt_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown attempt key")
                .with_status(404)
        })?;
        rec.outcome = HandoffOutcome::TerminalRejected;
        rec.reserved_delta = Money::new(0, amount.currency).map_err(invalid)?;
        rec.reason = Some(reason);
        rec.reconcile_required = false;
        Ok(rec.clone())
    }

    /// Return the amount settled so far for a handoff attempt, or `None` if unknown.
    pub fn settled_amount(&self, attempt_key: &str) -> Option<Money> {
        let rec = self.records.get(attempt_key)?;
        Some(
            self.settled_by_attempt
                .get(attempt_key)
                .copied()
                .unwrap_or_else(|| Money::zero(rec.amount.currency)),
        )
    }

    /// Return the `(attempt_key, amount)` allocated to a bank statement row, if any.
    pub fn debit_allocation(&self, statement_row_id: &PrefixedUlid) -> Option<(&str, Money)> {
        self.debit_allocations
            .get(statement_row_id.as_str())
            .map(|(k, m)| (k.as_str(), *m))
    }

    /// Return all confirmed `(statement_row_id, amount)` debits settled against `attempt_key`.
    pub fn settled_debits(&self, attempt_key: &str) -> Vec<(String, Money)> {
        self.debit_allocations
            .iter()
            .filter(|(_, (owner, _))| owner == attempt_key)
            .map(|(row_id, (_, amount))| (row_id.clone(), *amount))
            .collect()
    }

    /// Settle one confirmed bank debit against both the request and execution reserves.
    ///
    /// - Replaying the same `statement_row_id` for the same attempt with the same `amount`
    ///   is a no-op (`replayed: true`).
    /// - Non-settled statuses (e.g. `PendingHold`) fail closed without mutating reserves.
    /// - Reusing a `statement_row_id` for another attempt or with a different amount fails with 409.
    pub fn settle_debit(
        &mut self,
        attempt_key: &str,
        statement_row_id: &PrefixedUlid,
        status: BankStatementEntryStatus,
        amount: Money,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        if status != BankStatementEntryStatus::PostedSettled {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.debit_not_settled",
                "Only a confirmed settled bank debit may reduce reserves",
            )
            .with_status(409));
        }
        let rec = self.records.get(attempt_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown attempt key")
                .with_status(404)
        })?;
        let attempt_amount = rec.amount;
        let current_outcome = rec.outcome;
        let order_key = rec.order_id.to_string();

        if let Some((owner_attempt, prior_amount)) =
            self.debit_allocations.get(statement_row_id.as_str())
        {
            if owner_attempt != attempt_key {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.debit_already_allocated",
                    "Statement debit is already allocated to another attempt",
                )
                .with_status(409));
            }
            if *prior_amount != amount {
                return Err(ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "Statement debit replay carries a conflicting amount",
                )
                .with_status(409));
            }
            let settled_total = self
                .settled_by_attempt
                .get(attempt_key)
                .copied()
                .unwrap_or_else(|| Money::zero(attempt_amount.currency));
            let open_amount = attempt_amount.checked_sub(settled_total).map_err(invalid)?;
            let (req_res, _, exec_res, executed, _) = self.balances();
            return Ok(SettlementReceipt {
                attempt_key: attempt_key.to_owned(),
                statement_row_id: statement_row_id.clone(),
                replayed: true,
                amount,
                open_amount,
                request_reserved_after: req_res,
                execution_reserved_after: exec_res,
                executed_after: executed,
                outcome: current_outcome,
            });
        }

        if !matches!(
            current_outcome,
            HandoffOutcome::Queued | HandoffOutcome::PartiallySettled
        ) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_state_conflict",
                "Cannot settle debit unless handoff is confirmed queued",
            )
            .with_status(409));
        }

        let already_settled = self
            .settled_by_attempt
            .get(attempt_key)
            .copied()
            .unwrap_or_else(|| Money::zero(attempt_amount.currency));
        let next_settled = already_settled.checked_add(amount).map_err(invalid)?;
        if next_settled.minor > attempt_amount.minor {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.settlement_exceeds_attempt",
                "Settled amount exceeds the reserved handoff amount",
            )
            .with_status(409));
        }

        self.pool.settle_both(amount)?;
        self.debit_allocations.insert(
            statement_row_id.to_string(),
            (attempt_key.to_owned(), amount),
        );
        self.settled_by_attempt
            .insert(attempt_key.to_owned(), next_settled);
        let open_amount = attempt_amount.checked_sub(next_settled).map_err(invalid)?;
        let next_outcome = if open_amount.minor == 0 {
            self.active_by_order.remove(&order_key);
            HandoffOutcome::Settled
        } else {
            HandoffOutcome::PartiallySettled
        };
        if let Some(rec) = self.records.get_mut(attempt_key) {
            rec.outcome = next_outcome;
            rec.reconcile_required = false;
        }
        let (req_res, _, exec_res, executed, _) = self.balances();
        Ok(SettlementReceipt {
            attempt_key: attempt_key.to_owned(),
            statement_row_id: statement_row_id.clone(),
            replayed: false,
            amount,
            open_amount,
            request_reserved_after: req_res,
            execution_reserved_after: exec_res,
            executed_after: executed,
            outcome: next_outcome,
        })
    }
}
