//! Binds unsigned payment-order draft handoffs to saved order versions,
//! execution-limit reserves, single queue job links, and unknown-outcome locks.

use aifina_core::{
    ActorKind, Money, OrgId, PaymentId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::ValidatedPaymentOrder58n;
use aifina_treasury::execution_limit_guard::{
    ExecutionLimitGuard, HandoffOutcome, HandoffRecord, HandoffRequest,
};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Active approval snapshot bound to a saved payment order.
#[derive(Debug, Clone)]
pub(crate) struct ApprovedOrderVersion {
    pub order_version: i64,
    pub amount: Money,
    pub payee_account20: String,
    pub payee_verified: bool,
    pub approved: bool,
    pub cancelled: bool,
    pub superseded_by: Option<PaymentId>,
    pub replaces_order_id: Option<PaymentId>,
}

/// Read-only view of the draft handoff attached to `GET /api/v1/bank/payment-orders/{orderId}`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftHandoffView {
    pub attempt_key: String,
    pub intent_digest: String,
    pub order_id: String,
    pub order_version: i64,
    pub policy_epoch: u64,
    pub actor_id: String,
    pub outcome: HandoffOutcome,
    pub job_id: Option<String>,
    pub payment: &'static str,
    pub paid_minor: String,
    pub currency: String,
    pub reconcile_required: bool,
    pub can_cancel: bool,
    pub can_retry_push: bool,
    pub reason: Option<String>,
    pub replaces_order_id: Option<String>,
    pub superseded_by: Option<String>,
}

/// Decision produced before enqueueing the unsigned draft job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreEnqueueDecision {
    /// Order is not enrolled in strict execution-limit handoff governance.
    ProceedUngoverned,
    /// Execution limit reserved (or re-used for the same attempt); enqueue the draft job.
    ProceedToEnqueue,
    /// Exact same attempt is already queued with a single job ID; allow idempotent replay.
    AlreadyQueued,
    /// Stopped intentionally between execution reservation and queue admission.
    StoppedAfterReserve,
}

/// Result of recording queue admission after `enqueue` commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnqueueOutcome {
    /// Queue admission confirmed; single job ID recorded.
    Queued,
    /// Queue response dropped after admission; handoff locked in `UnknownOutcome`.
    ResponseDropped,
}

/// Per-host coordinator linking saved payment orders, execution-limit guards,
/// single queue job IDs, and unknown-outcome locks.
#[derive(Debug, Default)]
pub(crate) struct DraftHandoffCoordinator {
    guards: BTreeMap<String, ExecutionLimitGuard>,
    approvals: BTreeMap<(String, String), ApprovedOrderVersion>,
    order_to_guard: BTreeMap<(String, String), String>,
    intents: BTreeMap<(String, String), DraftHandoffView>,
    stop_after_reserve: BTreeSet<(String, String)>,
    drop_queue_response: BTreeSet<(String, String)>,
}

impl DraftHandoffCoordinator {
    /// Compute canonical `sha256:...` digest of the handoff intent using RFC 8785 JCS.
    pub(crate) fn compute_intent_digest(
        org_id: &OrgId,
        order_id: &PaymentId,
        order_version: i64,
        amount: Money,
        payee_account20: &str,
    ) -> Result<String, ProblemDetails> {
        let payload = json!({
            "orgId": org_id,
            "orderId": order_id,
            "orderVersion": order_version,
            "amount": amount,
            "payeeAccount20": payee_account20,
        });
        let bytes = canonicalize_jcs_bytes(&payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("failed to canonicalize handoff intent: {e}"),
            )
            .with_status(422)
        })?;
        let digest = Sha256::digest(&bytes);
        Ok(format!("sha256:{}", hex::encode(digest)))
    }

    /// Register or replace an [`ExecutionLimitGuard`] under `guard_key`.
    #[cfg(test)]
    pub(crate) fn register_guard(
        &mut self,
        guard_key: impl Into<String>,
        guard: ExecutionLimitGuard,
    ) {
        self.guards.insert(guard_key.into(), guard);
    }

    /// Borrow a registered [`ExecutionLimitGuard`] for inspection in tests.
    #[cfg(test)]
    pub(crate) fn guard(&self, guard_key: &str) -> Option<&ExecutionLimitGuard> {
        self.guards.get(guard_key)
    }

    /// Bind an approved order version to an execution-limit guard.
    #[cfg(test)]
    pub(crate) fn bind_order_approval(
        &mut self,
        guard_key: impl Into<String>,
        org_id: &OrgId,
        order_id: &PaymentId,
        approval: ApprovedOrderVersion,
    ) {
        let key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        self.order_to_guard.insert(key.clone(), guard_key.into());
        self.approvals.insert(key, approval);
    }

    /// Mark an approved order as cancelled (optionally linked to its replacement).
    #[cfg(test)]
    pub(crate) fn mark_order_cancelled(
        &mut self,
        org_id: &OrgId,
        order_id: &PaymentId,
        superseded_by: Option<PaymentId>,
    ) -> Result<(), ProblemDetails> {
        let key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        if let Some(view) = self.intents.get(&key)
            && matches!(
                view.outcome,
                HandoffOutcome::UnknownOutcome | HandoffOutcome::Queued
            )
        {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_outcome_unknown",
                "Cannot cancel order while bank handoff outcome is unknown or in flight",
            )
            .with_status(409));
        }
        let approval = self.approvals.get_mut(&key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.bank.payment_order_missing", "unknown payment order")
                .with_status(404)
        })?;
        approval.cancelled = true;
        approval.approved = false;
        if let Some(next_id) = superseded_by {
            approval.superseded_by = Some(next_id);
        }
        if let Some(view) = self.intents.get_mut(&key) {
            view.superseded_by = approval.superseded_by.as_ref().map(ToString::to_string);
        }
        Ok(())
    }

    /// Arm a one-shot pause between execution reservation and queue admission.
    #[cfg(test)]
    pub(crate) fn arm_stop_after_reserve(&mut self, org_id: &OrgId, order_id: &PaymentId) {
        self.stop_after_reserve
            .insert((org_id.as_str().to_owned(), order_id.as_str().to_owned()));
    }

    /// Arm a one-shot queue response drop immediately after queue admission.
    #[cfg(test)]
    pub(crate) fn arm_drop_queue_response(&mut self, org_id: &OrgId, order_id: &PaymentId) {
        self.drop_queue_response
            .insert((org_id.as_str().to_owned(), order_id.as_str().to_owned()));
    }

    /// Authorize a draft handoff against the saved order's current approval and execution reserve.
    pub(crate) fn pre_enqueue_authorize(
        &mut self,
        ctx: &TenantCtx,
        order: &ValidatedPaymentOrder58n,
        attempt_key: &str,
        requested_version: Option<i64>,
        now_ms: i64,
    ) -> Result<PreEnqueueDecision, ProblemDetails> {
        let order_key = (
            ctx.org_id.as_str().to_owned(),
            order.order_id.as_str().to_owned(),
        );
        let Some(approval) = self.approvals.get(&order_key).cloned() else {
            return Ok(PreEnqueueDecision::ProceedUngoverned);
        };
        if ctx.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "Only a human actor may push an unsigned payment draft",
            )
            .with_status(403));
        }
        if approval.cancelled {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.order_cancelled",
                "Payment order approval was cancelled; replacement requires a new decision",
            )
            .with_status(409));
        }
        if approval.superseded_by.is_some() {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.approval_stale",
                "Payment order was superseded by a newer revision",
            )
            .with_status(409));
        }
        if !approval.approved {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.approval_required",
                "Payment order lacks an active approval decision",
            )
            .with_status(409));
        }
        if !approval.payee_verified {
            return Err(ProblemDetails::from_code(
                "aifina.bank.bec_account_quarantined",
                "Payee requisites are unverified or quarantined; handoff held",
            )
            .with_status(409));
        }
        if requested_version.is_some_and(|v| v != approval.order_version)
            || order.amount != approval.amount
            || order.payee_account20 != approval.payee_account20
        {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.approval_stale",
                "Saved order requisites or version no longer match the approved decision",
            )
            .with_status(409));
        }

        let Some(guard_key) = self.order_to_guard.get(&order_key).cloned() else {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.execution_reserve_missing",
                "Execution limit guard is not bound to this payment order",
            )
            .with_status(409));
        };
        let guard = self.guards.get_mut(&guard_key).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.execution_reserve_missing",
                "Execution limit guard not found",
            )
            .with_status(409)
        })?;

        let order_id = PaymentId::parse(order.order_id.as_str()).map_err(|_| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "payment order requires a pay_ prefixed ULID",
            )
            .with_status(422)
        })?;
        let intent_digest = Self::compute_intent_digest(
            &ctx.org_id,
            &order_id,
            approval.order_version,
            order.amount,
            &order.payee_account20,
        )?;

        let record = guard.authorize_handoff(
            HandoffRequest {
                attempt_key: attempt_key.to_owned(),
                intent_digest,
                order_id,
                order_version: approval.order_version,
                actor_id: ctx.actor_id.clone(),
                actor_kind: ctx.actor_kind,
                policy_epoch: ctx.policy_epoch,
                amount: order.amount,
                expires_at_ms: now_ms.saturating_add(300_000),
            },
            now_ms,
        )?;

        if record.outcome == HandoffOutcome::EscalatedBlocking {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.execution_limit_exceeded",
                "Execution limit exceeded under BlockingEscalate; no reserve taken and no job queued",
            )
            .with_status(409));
        }

        let view = build_view(&record, &approval);
        self.intents.insert(order_key.clone(), view);

        if record.outcome == HandoffOutcome::Queued {
            return Ok(PreEnqueueDecision::AlreadyQueued);
        }
        if record.outcome == HandoffOutcome::UnknownOutcome {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_outcome_unknown",
                "Previous handoff outcome is unknown; reconcile before retrying",
            )
            .with_status(409));
        }
        if self.stop_after_reserve.remove(&order_key) {
            return Ok(PreEnqueueDecision::StoppedAfterReserve);
        }
        Ok(PreEnqueueDecision::ProceedToEnqueue)
    }

    /// Record queue admission and single job link before returning `202 Accepted`.
    pub(crate) fn record_enqueued(
        &mut self,
        ctx: &TenantCtx,
        order_id: &PaymentId,
        attempt_key: &str,
        job_id: &str,
        order: &ValidatedPaymentOrder58n,
    ) -> Result<EnqueueOutcome, ProblemDetails> {
        let org_id = &ctx.org_id;
        let order_key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        let drop_response = self.drop_queue_response.remove(&order_key);

        if let Some(guard_key) = self.order_to_guard.get(&order_key).cloned()
            && let Some(guard) = self.guards.get_mut(&guard_key)
        {
            let mut rec = guard.record_queued(attempt_key, job_id)?;
            if drop_response {
                rec = guard.mark_outcome_unknown(attempt_key, "queue_response_dropped")?;
            }
            if let Some(approval) = self.approvals.get(&order_key) {
                self.intents.insert(order_key, build_view(&rec, approval));
            }
            return Ok(if drop_response {
                EnqueueOutcome::ResponseDropped
            } else {
                EnqueueOutcome::Queued
            });
        }

        let digest =
            Self::compute_intent_digest(org_id, order_id, 1, order.amount, &order.payee_account20)?;
        let outcome = if drop_response {
            HandoffOutcome::UnknownOutcome
        } else {
            HandoffOutcome::Queued
        };
        self.intents.insert(
            order_key,
            DraftHandoffView {
                attempt_key: attempt_key.to_owned(),
                intent_digest: digest,
                order_id: order_id.as_str().to_owned(),
                order_version: 1,
                policy_epoch: ctx.policy_epoch,
                actor_id: ctx.actor_id.as_str().to_owned(),
                outcome,
                job_id: Some(job_id.to_owned()),
                payment: "unconfirmed",
                paid_minor: "0".to_owned(),
                currency: order.amount.currency.as_str().to_owned(),
                reconcile_required: drop_response,
                can_cancel: false,
                can_retry_push: false,
                reason: drop_response.then(|| "queue_response_dropped".to_owned()),
                replaces_order_id: None,
                superseded_by: None,
            },
        );
        Ok(if drop_response {
            EnqueueOutcome::ResponseDropped
        } else {
            EnqueueOutcome::Queued
        })
    }

    /// Attempt to cancel a handoff reservation; blocked whenever outcome is `UnknownOutcome` or `Queued`.
    #[cfg(test)]
    pub(crate) fn cancel_handoff(
        &mut self,
        org_id: &OrgId,
        order_id: &PaymentId,
        attempt_key: &str,
        reason: &str,
    ) -> Result<HandoffRecord, ProblemDetails> {
        let order_key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        let guard_key = self
            .order_to_guard
            .get(&order_key)
            .cloned()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.treasury.handoff_not_found",
                    "Unknown order handoff",
                )
                .with_status(404)
            })?;
        let guard = self.guards.get_mut(&guard_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown guard")
                .with_status(404)
        })?;
        let rec = guard.cancel_before_handoff(attempt_key, reason)?;
        if let Some(approval) = self.approvals.get(&order_key) {
            self.intents.insert(order_key, build_view(&rec, approval));
        }
        Ok(rec)
    }

    /// Record a verified terminal bank rejection, releasing the execution reserve exactly once.
    #[cfg(test)]
    pub(crate) fn record_terminal_bank_rejection(
        &mut self,
        org_id: &OrgId,
        order_id: &PaymentId,
        attempt_key: &str,
        reason: &str,
    ) -> Result<HandoffRecord, ProblemDetails> {
        let order_key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        let guard_key = self
            .order_to_guard
            .get(&order_key)
            .cloned()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.treasury.handoff_not_found",
                    "Unknown order handoff",
                )
                .with_status(404)
            })?;
        let guard = self.guards.get_mut(&guard_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown guard")
                .with_status(404)
        })?;
        let rec = guard.release_after_confirmed_rejection(attempt_key, reason)?;
        if let Some(approval) = self.approvals.get(&order_key) {
            self.intents.insert(order_key, build_view(&rec, approval));
        }
        Ok(rec)
    }

    /// Lookup the current handoff view by `(org_id, order_id)`.
    /// Remains available even when background bank workers are stopped.
    pub(crate) fn lookup_by_order(
        &self,
        org_id: &OrgId,
        order_id: &PaymentId,
    ) -> Option<DraftHandoffView> {
        self.intents
            .get(&(org_id.as_str().to_owned(), order_id.as_str().to_owned()))
            .cloned()
    }
}

fn build_view(record: &HandoffRecord, approval: &ApprovedOrderVersion) -> DraftHandoffView {
    let can_cancel = record.outcome == HandoffOutcome::ReservedForHandoff;
    let can_retry_push = matches!(
        record.outcome,
        HandoffOutcome::ReservedForHandoff
            | HandoffOutcome::TerminalRejected
            | HandoffOutcome::CancelledBeforeHandoff
    );
    DraftHandoffView {
        attempt_key: record.attempt_key.clone(),
        intent_digest: record.intent_digest.clone(),
        order_id: record.order_id.as_str().to_owned(),
        order_version: record.order_version,
        policy_epoch: record.policy_epoch,
        actor_id: record.actor_id.as_str().to_owned(),
        outcome: record.outcome,
        job_id: record.job_id.clone(),
        payment: "unconfirmed",
        paid_minor: "0".to_owned(),
        currency: record.amount.currency.as_str().to_owned(),
        reconcile_required: record.reconcile_required,
        can_cancel,
        can_retry_push,
        reason: record.reason.clone(),
        replaces_order_id: approval.replaces_order_id.as_ref().map(ToString::to_string),
        superseded_by: approval.superseded_by.as_ref().map(ToString::to_string),
    }
}
