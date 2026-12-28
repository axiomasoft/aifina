//! Binds unsigned payment-order draft handoffs to saved order versions,
//! execution-limit reserves, single queue job links, and unknown-outcome locks.

use super::status::{
    BankResponseEvent, BankResponseKind, BankStatusJournal, BankStatusPollResult,
    BankStatusReconcileResult, EventDisposition, ExpectedHandoffBinding, OrgStatusJournalSnapshot,
};
use aifina_core::{
    ActorKind, Money, OrgId, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::{BankStatementEntryStatus, ValidatedPaymentOrder58n};
use aifina_treasury::execution_limit_guard::{
    ExecutionLimitGuard, HandoffOutcome, HandoffRecord, HandoffRequest, SettlementReceipt,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Active approval snapshot bound to a saved payment order.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovedOrderVersion {
    /// Approved revision number of the saved payment order.
    pub order_version: i64,
    /// Approved payment amount in ISO 4217 minor units.
    pub amount: Money,
    /// Approved 20-digit payee bank account.
    pub payee_account20: String,
    /// Whether the payee requisites passed BEC / directory verification.
    pub payee_verified: bool,
    /// Whether an active approval decision is currently in effect.
    pub approved: bool,
    /// Whether the approved order has been confirmed cancelled.
    pub cancelled: bool,
    /// Replacement payment order ID when superseded.
    pub superseded_by: Option<PaymentId>,
    /// Prior payment order ID replaced by this order, if any.
    pub replaces_order_id: Option<PaymentId>,
}

/// Read-only view of the draft handoff attached to `GET /api/v1/bank/payment-orders/{orderId}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftHandoffView {
    pub attempt_key: String,
    pub intent_digest: String,
    pub order_id: String,
    pub order_version: i64,
    pub policy_epoch: u64,
    pub actor_id: String,
    pub outcome: HandoffOutcome,
    pub status_kind: BankResponseKind,
    pub job_id: Option<String>,
    pub external_ref: Option<String>,
    pub payment: String,
    pub paid: Money,
    pub paid_minor: String,
    pub currency: String,
    pub reconcile_required: bool,
    pub manual_reconcile_required: bool,
    pub reserve_owner_notified: bool,
    pub can_cancel: bool,
    pub can_retry_push: bool,
    pub reason: Option<String>,
    pub replaces_order_id: Option<String>,
    pub superseded_by: Option<String>,
    pub event_log: Vec<BankResponseEvent>,
}

/// Confirmed bank debit allocation attached to an order's budget balance snapshot.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MatchedDebitView {
    pub statement_row_id: String,
    pub amount: Money,
    pub status: &'static str,
    pub confirmed: bool,
}

/// Read-only budget and execution-limit balance snapshot attached to `GET /api/v1/bank/payment-orders/{orderId}`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OrderBudgetBalancesView {
    pub request_limit: Money,
    pub request_reserved: Money,
    pub execution_limit: Money,
    pub execution_reserved: Money,
    pub executed: Money,
    pub execution_policy: aifina_treasury::bdds_guard::LimitPolicy,
    pub order_amount: Money,
    pub overrun: Money,
    pub paid: Money,
    pub open_amount: Money,
    pub matched_debits: Vec<MatchedDebitView>,
}

/// Decision produced before enqueueing the unsigned draft job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreEnqueueDecision {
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

/// Serializable per-org snapshot persisted in `bnk_draft_handoff_state`.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrgHandoffSnapshot {
    guards: BTreeMap<String, ExecutionLimitGuard>,
    approvals: BTreeMap<String, ApprovedOrderVersion>,
    order_to_guard: BTreeMap<String, String>,
    intents: BTreeMap<String, DraftHandoffView>,
    cancelled_request_releases: Vec<String>,
    status_journal: OrgStatusJournalSnapshot,
}

/// Per-host coordinator linking saved payment orders, execution-limit guards,
/// single queue job IDs, and unknown-outcome locks.
#[derive(Debug, Default)]
pub(crate) struct DraftHandoffCoordinator {
    guards: BTreeMap<String, ExecutionLimitGuard>,
    approvals: BTreeMap<(String, String), ApprovedOrderVersion>,
    order_to_guard: BTreeMap<(String, String), String>,
    intents: BTreeMap<(String, String), DraftHandoffView>,
    cancelled_request_releases: BTreeSet<(String, String)>,
    status_journal: BankStatusJournal,
    loaded_orgs: BTreeSet<String>,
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

    /// Returns whether `org_id` has already been hydrated from durable storage.
    pub(crate) fn is_org_loaded(&self, org_id: &OrgId) -> bool {
        self.loaded_orgs.contains(org_id.as_str())
    }

    /// Marks `org_id` as hydrated from durable storage.
    pub(crate) fn mark_org_loaded(&mut self, org_id: &OrgId) {
        self.loaded_orgs.insert(org_id.as_str().to_owned());
    }

    /// Export durable coordinator state for `org_id` as canonical RFC 8785 JCS JSON.
    pub(crate) fn export_org_state(&self, org_id: &OrgId) -> Result<String, ProblemDetails> {
        let org = org_id.as_str();
        let prefix = format!("{org}:");
        let snap = OrgHandoffSnapshot {
            guards: self
                .guards
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix) || *k == org)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            approvals: self
                .approvals
                .iter()
                .filter(|((o, _), _)| o == org)
                .map(|((_, ord), v)| (ord.clone(), v.clone()))
                .collect(),
            order_to_guard: self
                .order_to_guard
                .iter()
                .filter(|((o, _), _)| o == org)
                .map(|((_, ord), g)| (ord.clone(), g.clone()))
                .collect(),
            intents: self
                .intents
                .iter()
                .filter(|((o, _), _)| o == org)
                .map(|((_, ord), v)| (ord.clone(), v.clone()))
                .collect(),
            cancelled_request_releases: self
                .cancelled_request_releases
                .iter()
                .filter(|(o, _)| o == org)
                .map(|(_, ord)| ord.clone())
                .collect(),
            status_journal: self.status_journal.export_org(org_id),
        };
        canonicalize_jcs_string(&snap).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.storage_error",
                format!("failed to serialize handoff state: {e}"),
            )
            .with_status(500)
        })
    }

    /// Import durable coordinator state for `org_id` from canonical JSON.
    pub(crate) fn import_org_state(
        &mut self,
        org_id: &OrgId,
        state_jcs: &str,
    ) -> Result<(), ProblemDetails> {
        let snap: OrgHandoffSnapshot = serde_json::from_str(state_jcs).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.storage_error",
                format!("failed to deserialize handoff state: {e}"),
            )
            .with_status(500)
        })?;
        let org = org_id.as_str().to_owned();
        for (k, v) in snap.guards {
            self.guards.insert(k, v);
        }
        for (ord, v) in snap.approvals {
            self.approvals.insert((org.clone(), ord), v);
        }
        for (ord, g) in snap.order_to_guard {
            self.order_to_guard.insert((org.clone(), ord), g);
        }
        for (ord, v) in snap.intents {
            self.intents.insert((org.clone(), ord), v);
        }
        for ord in snap.cancelled_request_releases {
            self.cancelled_request_releases.insert((org.clone(), ord));
        }
        self.status_journal.import_org(org_id, snap.status_journal);
        self.loaded_orgs.insert(org);
        Ok(())
    }

    /// Register or replace an [`ExecutionLimitGuard`] under `guard_key`.
    pub(crate) fn register_guard(
        &mut self,
        guard_key: impl Into<String>,
        guard: ExecutionLimitGuard,
    ) {
        self.guards.insert(guard_key.into(), guard);
    }

    /// Borrow a registered [`ExecutionLimitGuard`] for inspection.
    pub(crate) fn guard(&self, guard_key: &str) -> Option<&ExecutionLimitGuard> {
        self.guards.get(guard_key)
    }

    /// Bind an approved order version to an execution-limit guard.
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

    /// Mark an approved order as cancelled (optionally linked to its replacement),
    /// releasing its request-stage reserve exactly once (idempotent on replay).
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
        let amount_to_release = {
            let approval = self.approvals.get_mut(&key).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.bank.payment_order_missing",
                    "unknown payment order",
                )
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
            approval.amount
        };
        if !self.cancelled_request_releases.contains(&key) {
            if let Some(guard_key) = self.order_to_guard.get(&key).cloned()
                && let Some(guard) = self.guards.get_mut(&guard_key)
            {
                guard.release_cancelled_request(amount_to_release)?;
            }
            self.cancelled_request_releases.insert(key);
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

    /// Authorize a draft handoff against the saved order's current approval, execution reserve,
    /// and any durable `bnk_sync_job` row already persisted for this order.
    pub(crate) fn pre_enqueue_authorize(
        &mut self,
        ctx: &TenantCtx,
        order: &ValidatedPaymentOrder58n,
        attempt_key: &str,
        requested_version: Option<i64>,
        existing_job: Option<&aifina_treasury::sync_worker::DraftJobRef>,
        now_ms: i64,
    ) -> Result<PreEnqueueDecision, ProblemDetails> {
        let order_key = (
            ctx.org_id.as_str().to_owned(),
            order.order_id.as_str().to_owned(),
        );
        if ctx.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "Only a human actor may push an unsigned payment draft",
            )
            .with_status(403));
        }
        let Some(approval) = self.approvals.get(&order_key).cloned() else {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.approval_required",
                "Payment order lacks an active approval decision and execution reserve",
            )
            .with_status(409));
        };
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

        let mut record = guard.authorize_handoff(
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

        // Cross-check against durable `bnk_sync_job` state before admitting or resuming.
        if let Some(job) = existing_job {
            if record.outcome == HandoffOutcome::UnknownOutcome {
                let view = build_view(&record, &approval);
                self.intents.insert(order_key, view);
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.handoff_outcome_unknown",
                    "Previous handoff outcome is unknown; reconcile before retrying",
                )
                .with_status(409));
            }
            if job.request_key == attempt_key {
                if record.outcome == HandoffOutcome::ReservedForHandoff {
                    record = guard.record_queued(attempt_key, &job.job_id)?;
                }
                let view = build_view(&record, &approval);
                self.intents.insert(order_key, view);
                return Ok(PreEnqueueDecision::AlreadyQueued);
            }
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_outcome_unknown",
                "Durable bank queue job already exists for a different attempt key; reconcile before retrying",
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

    /// Release a newly taken execution reservation when deterministic `enqueue` or state
    /// persistence fails before any durable `bnk_sync_job` row is created.
    pub(crate) fn rollback_on_enqueue_failure(
        &mut self,
        org_id: &OrgId,
        order_id: &PaymentId,
        attempt_key: &str,
        reason: &str,
    ) {
        let order_key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        if let Some(guard_key) = self.order_to_guard.get(&order_key).cloned()
            && let Some(guard) = self.guards.get_mut(&guard_key)
            && guard
                .rollback_failed_reservation(attempt_key, reason)
                .is_ok()
            && self
                .intents
                .get(&order_key)
                .is_some_and(|v| v.attempt_key == attempt_key)
        {
            self.intents.remove(&order_key);
        }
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
                status_kind: BankResponseKind::NoResult,
                job_id: Some(job_id.to_owned()),
                external_ref: None,
                payment: "unconfirmed".to_owned(),
                paid: Money::zero(order.amount.currency),
                paid_minor: "0".to_owned(),
                currency: order.amount.currency.as_str().to_owned(),
                reconcile_required: drop_response,
                manual_reconcile_required: false,
                reserve_owner_notified: false,
                can_cancel: false,
                can_retry_push: false,
                reason: drop_response.then(|| "queue_response_dropped".to_owned()),
                replaces_order_id: None,
                superseded_by: None,
                event_log: Vec::new(),
            },
        );
        Ok(if drop_response {
            EnqueueOutcome::ResponseDropped
        } else {
            EnqueueOutcome::Queued
        })
    }

    /// Attempt to cancel a handoff reservation; blocked whenever outcome is `UnknownOutcome` or `Queued`.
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

    /// Sync an external bank reference read from durable storage into the status journal.
    pub(crate) fn sync_external_ref(
        &mut self,
        org_id: &OrgId,
        order_id: &PaymentId,
        external_ref: &str,
    ) {
        let key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        if let Some(view) = self.intents.get_mut(&key)
            && let Some(job_id) = view.job_id.as_deref()
        {
            self.status_journal
                .link_external_ref(org_id, job_id, external_ref);
            view.external_ref = self.status_journal.external_ref(org_id, job_id);
        }
    }

    /// Return the active `(job_id, attempt_key, order_version)` binding for server-side polling.
    pub(crate) fn active_binding(
        &self,
        org_id: &OrgId,
        order_id: &PaymentId,
    ) -> Result<(String, String, i64), ProblemDetails> {
        let order_key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        let current = self.intents.get(&order_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown order handoff")
                .with_status(404)
        })?;
        let job_id = current.job_id.clone().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.handoff_state_conflict",
                "Handoff has no linked queue job ID",
            )
            .with_status(409)
        })?;
        Ok((job_id, current.attempt_key.clone(), current.order_version))
    }

    /// Reconcile a bank status poll result against the active handoff binding.
    ///
    /// - Never re-submits the draft.
    /// - Ignores stale/foreign events (`job_id`, `attempt_key`, `order_version` mismatch).
    /// - On `Unavailable`, marks `ManualReconcileRequired` without releasing reserves.
    /// - On verified `TerminalRejected`, releases the execution reserve once and notifies owner.
    pub(crate) fn apply_bank_status_poll(
        &mut self,
        org_id: &OrgId,
        order_id: &PaymentId,
        attempt_key: &str,
        job_id: &str,
        order_version: i64,
        poll: BankStatusPollResult,
    ) -> Result<BankStatusReconcileResult, ProblemDetails> {
        let order_key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        let current = self.intents.get(&order_key).cloned().ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown order handoff")
                .with_status(404)
        })?;
        let active_job = current.job_id.clone().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.handoff_state_conflict",
                "Handoff has no linked queue job ID",
            )
            .with_status(409)
        })?;
        let binding = ExpectedHandoffBinding {
            org_id,
            order_id,
            job_id: &active_job,
            attempt_key: &current.attempt_key,
            order_version: current.order_version,
            current_outcome: current.outcome,
        };

        let mut replayed_event = false;
        let mut ignored_stale_event = false;
        let mut reserve_released_once = false;

        match poll {
            BankStatusPollResult::Unavailable { reason } => {
                if job_id != active_job
                    || attempt_key != current.attempt_key
                    || order_version != current.order_version
                {
                    ignored_stale_event = true;
                } else {
                    self.status_journal
                        .record_manual_reconcile(&binding, &reason, 0);
                    if let Some(view) = self.intents.get_mut(&order_key) {
                        view.reconcile_required = true;
                        view.manual_reconcile_required = true;
                        view.status_kind = self.status_journal.last_kind(org_id, order_id);
                        view.reason = Some(reason);
                        view.event_log = self.status_journal.events(org_id, order_id);
                    }
                }
            }
            BankStatusPollResult::NoResult {
                event_id,
                observed_at_ms,
            } => {
                let disp = self.status_journal.record_event(
                    &binding,
                    BankResponseEvent {
                        event_id,
                        job_id: job_id.to_owned(),
                        external_ref: None,
                        attempt_key: attempt_key.to_owned(),
                        order_id: order_id.as_str().to_owned(),
                        order_version,
                        kind: BankResponseKind::NoResult,
                        reason: None,
                        observed_at_ms,
                    },
                );
                replayed_event = disp == EventDisposition::Replayed;
                ignored_stale_event = disp == EventDisposition::IgnoredStale;
            }
            BankStatusPollResult::DraftAccepted {
                event_id,
                external_ref,
                observed_at_ms,
            } => {
                let disp = self.status_journal.record_event(
                    &binding,
                    BankResponseEvent {
                        event_id,
                        job_id: job_id.to_owned(),
                        external_ref: Some(external_ref.clone()),
                        attempt_key: attempt_key.to_owned(),
                        order_id: order_id.as_str().to_owned(),
                        order_version,
                        kind: BankResponseKind::DraftAccepted,
                        reason: None,
                        observed_at_ms,
                    },
                );
                replayed_event = disp == EventDisposition::Replayed;
                ignored_stale_event = disp == EventDisposition::IgnoredStale;
                if disp == EventDisposition::Applied
                    && let Some(guard_key) = self.order_to_guard.get(&order_key).cloned()
                    && let Some(guard) = self.guards.get_mut(&guard_key)
                {
                    let rec = guard.record_queued(&current.attempt_key, &active_job)?;
                    if let Some(approval) = self.approvals.get(&order_key) {
                        self.intents
                            .insert(order_key.clone(), build_view(&rec, approval));
                    }
                }
            }
            BankStatusPollResult::TerminalRejected {
                event_id,
                external_ref,
                reason,
                observed_at_ms,
            } => {
                let disp = self.status_journal.record_event(
                    &binding,
                    BankResponseEvent {
                        event_id,
                        job_id: job_id.to_owned(),
                        external_ref,
                        attempt_key: attempt_key.to_owned(),
                        order_id: order_id.as_str().to_owned(),
                        order_version,
                        kind: BankResponseKind::TerminalRejected,
                        reason: Some(reason.clone()),
                        observed_at_ms,
                    },
                );
                replayed_event = disp == EventDisposition::Replayed;
                ignored_stale_event = disp == EventDisposition::IgnoredStale;
                if disp == EventDisposition::Applied
                    && let Some(guard_key) = self.order_to_guard.get(&order_key).cloned()
                    && let Some(guard) = self.guards.get_mut(&guard_key)
                {
                    let was_terminal = current.outcome == HandoffOutcome::TerminalRejected;
                    let rec =
                        guard.release_after_confirmed_rejection(&current.attempt_key, &reason)?;
                    reserve_released_once = !was_terminal;
                    self.status_journal
                        .mark_reserve_owner_notified(org_id, order_id);
                    if let Some(approval) = self.approvals.get(&order_key) {
                        self.intents
                            .insert(order_key.clone(), build_view(&rec, approval));
                    }
                }
            }
        }

        let status_kind = self.status_journal.last_kind(org_id, order_id);
        let external_ref = self.status_journal.external_ref(org_id, &active_job);
        let reserve_owner_notified = self
            .status_journal
            .is_reserve_owner_notified(org_id, order_id);
        let event_log = self.status_journal.events(org_id, order_id);
        let view = self.intents.get_mut(&order_key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.treasury.handoff_not_found", "Unknown order handoff")
                .with_status(404)
        })?;
        view.status_kind = status_kind;
        view.external_ref = external_ref.clone();
        view.reserve_owner_notified = reserve_owner_notified;
        view.manual_reconcile_required = status_kind == BankResponseKind::ManualReconcileRequired;
        view.event_log = event_log.clone();
        Ok(BankStatusReconcileResult {
            kind: status_kind,
            job_id: active_job,
            external_ref,
            attempt_key: view.attempt_key.clone(),
            order_version: view.order_version,
            reconcile_required: view.reconcile_required,
            manual_reconcile_required: view.manual_reconcile_required,
            replayed_event,
            ignored_stale_event,
            reserve_released_once,
            reserve_owner_notified,
            payment: view.payment.clone(),
            paid: view.paid,
            reason: view.reason.clone(),
            event_log,
        })
    }

    /// Synchronize a confirmed B31 settlement (`trs_payment_request.paid`) into the order's
    /// execution-limit handoff guard. Returns `Ok(None)` when the order has no tracked handoff
    /// or no additional settled amount to apply.
    pub(crate) fn settle_b31_cumulative(
        &mut self,
        org_id: &OrgId,
        order_id: &PaymentId,
        statement_row_id: &PrefixedUlid,
        cumulative_paid: Money,
    ) -> Result<Option<SettlementReceipt>, ProblemDetails> {
        let order_key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        let Some(attempt_key) = self.intents.get(&order_key).map(|v| v.attempt_key.clone()) else {
            return Ok(None);
        };
        let Some(guard_key) = self.order_to_guard.get(&order_key).cloned() else {
            return Ok(None);
        };
        let Some(guard) = self.guards.get(&guard_key) else {
            return Ok(None);
        };
        if let Some((owner_attempt, prior_amount)) = guard.debit_allocation(statement_row_id) {
            if owner_attempt != attempt_key {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.debit_already_allocated",
                    "Statement debit is already allocated to another attempt",
                )
                .with_status(409));
            }
            return self
                .settle_confirmed_debit(
                    org_id,
                    order_id,
                    &attempt_key,
                    statement_row_id,
                    BankStatementEntryStatus::PostedSettled,
                    prior_amount,
                )
                .map(Some);
        }
        let already = guard
            .settled_amount(&attempt_key)
            .unwrap_or_else(|| Money::zero(cumulative_paid.currency));
        let delta = cumulative_paid.checked_sub(already).map_err(|_| {
            ProblemDetails::from_code(
                "aifina.treasury.handoff_state_conflict",
                "B31 cumulative paid amount conflicts with handoff settlement state",
            )
            .with_status(409)
        })?;
        if delta.minor == 0 {
            return Ok(None);
        }
        if delta.minor < 0 {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.handoff_state_conflict",
                "B31 cumulative paid amount regressed below handoff settled amount",
            )
            .with_status(409));
        }
        self.settle_confirmed_debit(
            org_id,
            order_id,
            &attempt_key,
            statement_row_id,
            BankStatementEntryStatus::PostedSettled,
            delta,
        )
        .map(Some)
    }

    /// Settle a confirmed B31 bank debit against both reserves; rejects unconfirmed movements.
    pub(crate) fn settle_confirmed_debit(
        &mut self,
        org_id: &OrgId,
        order_id: &PaymentId,
        attempt_key: &str,
        statement_row_id: &PrefixedUlid,
        status: BankStatementEntryStatus,
        amount: Money,
    ) -> Result<SettlementReceipt, ProblemDetails> {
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
        let receipt = guard.settle_debit(attempt_key, statement_row_id, status, amount)?;
        let settled = guard
            .settled_amount(attempt_key)
            .unwrap_or_else(|| Money::zero(amount.currency));
        if let Some(view) = self.intents.get_mut(&order_key) {
            view.outcome = receipt.outcome;
            view.paid = settled;
            view.paid_minor = settled.minor.to_string();
            view.payment = if receipt.outcome == HandoffOutcome::Settled {
                "settled".to_owned()
            } else {
                "partially_settled".to_owned()
            };
        }
        Ok(receipt)
    }

    /// Lookup the current handoff view by `(org_id, order_id)`.
    /// Remains available even when background bank workers are stopped.
    pub(crate) fn lookup_by_order(
        &self,
        org_id: &OrgId,
        order_id: &PaymentId,
    ) -> Option<DraftHandoffView> {
        let mut view = self
            .intents
            .get(&(org_id.as_str().to_owned(), order_id.as_str().to_owned()))
            .cloned()?;
        view.status_kind = self.status_journal.last_kind(org_id, order_id);
        if let Some(job_id) = view.job_id.as_deref() {
            view.external_ref = self.status_journal.external_ref(org_id, job_id);
        }
        view.manual_reconcile_required =
            view.status_kind == BankResponseKind::ManualReconcileRequired;
        view.reserve_owner_notified = self
            .status_journal
            .is_reserve_owner_notified(org_id, order_id);
        view.event_log = self.status_journal.events(org_id, order_id);
        Some(view)
    }

    /// Build a read-only budget & matched-debit snapshot for `(org_id, order_id)`
    /// strictly from the registered [`ExecutionLimitGuard`].
    pub(crate) fn budget_balances_for_order(
        &self,
        org_id: &OrgId,
        order_id: &PaymentId,
    ) -> Option<OrderBudgetBalancesView> {
        let key = (org_id.as_str().to_owned(), order_id.as_str().to_owned());
        let approval = self.approvals.get(&key)?;
        let guard_key = self.order_to_guard.get(&key)?;
        let guard = self.guards.get(guard_key)?;
        let (req_res, req_lim, exec_res, executed, exec_lim) = guard.balances();
        let currency = req_lim.currency;
        let zero = Money::zero(currency);
        let attempt_key = self.intents.get(&key).map(|v| v.attempt_key.as_str());
        let paid = attempt_key
            .and_then(|k| guard.settled_amount(k))
            .unwrap_or(zero);
        let open_amount = approval
            .amount
            .checked_sub(paid)
            .ok()
            .filter(|m| m.minor >= 0)
            .unwrap_or(zero);
        let matched_debits = attempt_key
            .map(|k| {
                guard
                    .settled_debits(k)
                    .into_iter()
                    .map(|(statement_row_id, amount)| MatchedDebitView {
                        statement_row_id,
                        amount,
                        status: "POSTED_SETTLED",
                        confirmed: true,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let overrun = match self.intents.get(&key).map(|v| v.outcome) {
            Some(
                HandoffOutcome::ReservedForHandoff
                | HandoffOutcome::Queued
                | HandoffOutcome::UnknownOutcome
                | HandoffOutcome::PartiallySettled
                | HandoffOutcome::Settled,
            ) => executed
                .checked_add(exec_res)
                .ok()
                .and_then(|total| {
                    total
                        .minor
                        .checked_sub(exec_lim.minor)
                        .and_then(|diff| Money::new(diff.max(0), currency).ok())
                })
                .unwrap_or(zero),
            _ => guard
                .pool()
                .execution_overrun(approval.amount)
                .unwrap_or(zero),
        };
        Some(OrderBudgetBalancesView {
            request_limit: req_lim,
            request_reserved: req_res,
            execution_limit: exec_lim,
            execution_reserved: exec_res,
            executed,
            execution_policy: guard.pool().execution_policy(),
            order_amount: approval.amount,
            overrun,
            paid,
            open_amount,
            matched_debits,
        })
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
        status_kind: BankResponseKind::NoResult,
        job_id: record.job_id.clone(),
        external_ref: None,
        payment: "unconfirmed".to_owned(),
        paid: Money::zero(record.amount.currency),
        paid_minor: "0".to_owned(),
        currency: record.amount.currency.as_str().to_owned(),
        reconcile_required: record.reconcile_required,
        manual_reconcile_required: false,
        reserve_owner_notified: false,
        can_cancel,
        can_retry_push,
        reason: record.reason.clone(),
        replaces_order_id: approval.replaces_order_id.as_ref().map(ToString::to_string),
        superseded_by: approval.superseded_by.as_ref().map(ToString::to_string),
        event_log: Vec::new(),
    }
}
