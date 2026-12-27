//! Escalation decision, re-review, and replacement lifecycle (B41: Z131, Z132, Z136).
//!
//! Keeps beneficiary quarantine (`BEC_HOLD`) strictly separate from budget-limit overruns
//! (`ESCALATED_CFO`), rejects self-approval by the request initiator even under a second role,
//! rejects stale budget revisions, preserves immutable decision history, and requires fresh
//! verification + cancellation (releasing reserve once) when amount or beneficiary changes.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{ActorId, Money, PaymentId, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::bdds_guard::{BddsBudgetGuard, Reservation, invalid};

/// Cause of a payment approval stop; quarantine and budget overrun are never conflated.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HoldReason {
    /// Budget limit exceeded under `BlockingEscalate`.
    BudgetLimitExceeded,
    /// Beneficiary bank details failed preflight or are awaiting independent confirmation.
    BecAccountQuarantined,
}

/// Resulting state of an escalation decision or re-review attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EscalationOutcome {
    /// Pending CFO/authorized decision; zero reserve taken and zero orders created.
    WaitingCfo,
    /// Rejected with explicit reason; zero reserve taken and zero orders created.
    RejectedWithReason,
    /// Held for suspicious beneficiary details; cannot be bypassed by raising budget limit.
    HeldBec,
    /// Approved under `Signal` policy with one reserve held and one draft order created (Z130).
    ApprovedSignal,
    /// Re-reviewed on an active budget revision and approved with one reserve and one draft order.
    ReReviewApproved,
    /// Previously approved request was cancelled (reserve released once) to allow replacement.
    CancelledForReplacement,
}

/// Verify that `actor_role` is authorized to decide payment escalations.
pub fn require_authorized_role(actor_role: &str) -> Result<(), ProblemDetails> {
    match actor_role.trim() {
        "cfo" | "owner" | "standalone_owner" | "treasury_approver" => Ok(()),
        _ => Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "Actor role is not authorized to decide payment escalations",
        )
        .with_status(403)),
    }
}

/// Immutable history record appended for every stop, re-review, rejection, or replacement link.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalationEvent {
    /// Caller attempt/idempotency key.
    pub attempt_key: String,
    /// Canonical SHA-256 intent digest (`sha256:...`).
    pub intent_digest: String,
    /// Physical actor who performed the step.
    pub actor_id: ActorId,
    /// Role used by the actor at the moment of the step.
    pub actor_role: String,
    /// Authorization policy epoch observed at this step.
    pub policy_epoch: u64,
    /// Budget revision checked or recorded at this step.
    pub budget_revision_no: i64,
    /// Action label (`initial_stop`, `reject`, `re_review`, `cancel_replace`).
    pub action: String,
    /// Outcome after evaluating this step.
    pub outcome: EscalationOutcome,
    /// Overrun calculated at this step (zero when within limit or quarantined).
    pub overrun: Money,
    /// Reserve delta applied by this step (negative on cancellation release).
    pub reserved_delta: Money,
    /// Optional human/machine reason code.
    pub reason: Option<String>,
}

/// State tracked for one escalated or held payment request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalationEntry {
    /// Request identifier.
    pub request_id: PaymentId,
    /// Original physical initiator; blocked from approving under any role.
    pub initiator_id: ActorId,
    /// Bound payment amount.
    pub amount: Money,
    /// Bound beneficiary bank account.
    pub payee_account: String,
    /// Reason for the stop.
    pub hold_reason: HoldReason,
    /// Current outcome.
    pub outcome: EscalationOutcome,
    /// Last budget revision confirmed against this entry.
    pub budget_revision_no: i64,
    /// True once reserved in calendar and one draft order materialized.
    pub order_created: bool,
    /// True while this request currently holds an active budget reservation.
    pub reserve_held: bool,
    /// Link to the prior request when created as a replacement (Z136).
    pub linked_previous_request_id: Option<PaymentId>,
    /// Next approver role shown while waiting.
    pub next_approver_role: Option<String>,
    /// Immutable audit history for this request.
    pub history: Vec<EscalationEvent>,
}

/// Inputs for re-reviewing an escalated request against a published budget revision.
#[derive(Clone, Debug)]
pub struct ReReviewRequest {
    /// Target payment request ID.
    pub request_id: PaymentId,
    /// Caller attempt/idempotency key.
    pub attempt_key: String,
    /// Canonical SHA-256 intent digest (`sha256:...`).
    pub intent_digest: String,
    /// Physical actor requesting re-review approval.
    pub actor_id: ActorId,
    /// Active role of `actor_id`.
    pub actor_role: String,
    /// Authorization policy epoch.
    pub policy_epoch: u64,
    /// Budget revision the caller believes is current.
    pub expected_budget_revision_no: i64,
    /// Latest active budget revision loaded from storage.
    pub active_budget_revision_no: i64,
    /// Submitted payment amount for binding check.
    pub request_amount: Money,
    /// Submitted beneficiary account for binding check.
    pub payee_account: String,
    /// Result of fresh beneficiary preflight verification.
    pub bec_verified: bool,
}

/// Coordinator enforcing escalation review, self-approval bans, and replacement isolation.
#[derive(Clone, Debug, Default)]
pub struct EscalationService {
    entries: BTreeMap<String, EscalationEntry>,
    idempotency: BTreeMap<String, (String, EscalationEvent)>,
}

impl EscalationService {
    /// Look up the current state and history for one request.
    pub fn get(&self, request_id: &PaymentId) -> Option<&EscalationEntry> {
        self.entries.get(request_id.as_str())
    }

    /// Record the initial stop (`ESCALATED_CFO` or `BEC_HOLD`) without reserving funds.
    #[allow(clippy::too_many_arguments)]
    pub fn record_initial_stop(
        &mut self,
        request_id: PaymentId,
        initiator_id: ActorId,
        amount: Money,
        payee_account: impl Into<String>,
        hold_reason: HoldReason,
        budget_revision_no: i64,
        overrun: Money,
        policy_epoch: u64,
        attempt_key: impl Into<String>,
        intent_digest: impl Into<String>,
    ) -> Result<EscalationEntry, ProblemDetails> {
        let attempt_key = attempt_key.into();
        let intent_digest = intent_digest.into();
        if let Some(ev) = self.check_replay(&attempt_key, &intent_digest)? {
            let entry = self
                .entries
                .get(request_id.as_str())
                .cloned()
                .ok_or_else(|| invalid(format!("Replay missing entry for {}", ev.attempt_key)))?;
            return Ok(entry);
        }
        let payee_account = payee_account.into();
        if amount.minor <= 0 || payee_account.trim().is_empty() {
            return Err(invalid("Positive amount and beneficiary account required"));
        }
        let (outcome, next_role, reason) = match hold_reason {
            HoldReason::BudgetLimitExceeded => (
                EscalationOutcome::WaitingCfo,
                Some("cfo".to_owned()),
                Some("budget_limit_exceeded".to_owned()),
            ),
            HoldReason::BecAccountQuarantined => (
                EscalationOutcome::HeldBec,
                Some("security_reviewer".to_owned()),
                Some("bec_account_quarantined".to_owned()),
            ),
        };
        let event = EscalationEvent {
            attempt_key: attempt_key.clone(),
            intent_digest: intent_digest.clone(),
            actor_id: initiator_id.clone(),
            actor_role: "initiator".to_owned(),
            policy_epoch,
            budget_revision_no,
            action: "initial_stop".to_owned(),
            outcome,
            overrun,
            reserved_delta: Money::zero(amount.currency),
            reason,
        };
        let entry = EscalationEntry {
            request_id: request_id.clone(),
            initiator_id,
            amount,
            payee_account,
            hold_reason,
            outcome,
            budget_revision_no,
            order_created: false,
            reserve_held: false,
            linked_previous_request_id: None,
            next_approver_role: next_role,
            history: vec![event.clone()],
        };
        self.idempotency.insert(attempt_key, (intent_digest, event));
        self.entries.insert(request_id.to_string(), entry.clone());
        Ok(entry)
    }

    /// Record a `Signal`-policy approval (Z130) with one active reserve and one draft order.
    #[allow(clippy::too_many_arguments)]
    pub fn record_signal_approval(
        &mut self,
        request_id: PaymentId,
        initiator_id: ActorId,
        approver_id: ActorId,
        actor_role: &str,
        amount: Money,
        payee_account: impl Into<String>,
        budget_revision_no: i64,
        overrun: Money,
        policy_epoch: u64,
        attempt_key: impl Into<String>,
        intent_digest: impl Into<String>,
    ) -> Result<EscalationEntry, ProblemDetails> {
        require_authorized_role(actor_role)?;
        let attempt_key = attempt_key.into();
        let intent_digest = intent_digest.into();
        if let Some(ev) = self.check_replay(&attempt_key, &intent_digest)? {
            let entry = self
                .entries
                .get(request_id.as_str())
                .cloned()
                .ok_or_else(|| invalid(format!("Replay missing entry for {}", ev.attempt_key)))?;
            return Ok(entry);
        }
        let payee_account = payee_account.into();
        if amount.minor <= 0 || payee_account.trim().is_empty() {
            return Err(invalid("Positive amount and beneficiary account required"));
        }
        let event = EscalationEvent {
            attempt_key: attempt_key.clone(),
            intent_digest: intent_digest.clone(),
            actor_id: approver_id,
            actor_role: actor_role.to_owned(),
            policy_epoch,
            budget_revision_no,
            action: "signal_approve".to_owned(),
            outcome: EscalationOutcome::ApprovedSignal,
            overrun,
            reserved_delta: amount,
            reason: (overrun.minor > 0).then(|| "budget_overrun_signalled".to_owned()),
        };
        let entry = EscalationEntry {
            request_id: request_id.clone(),
            initiator_id,
            amount,
            payee_account,
            hold_reason: HoldReason::BudgetLimitExceeded,
            outcome: EscalationOutcome::ApprovedSignal,
            budget_revision_no,
            order_created: true,
            reserve_held: true,
            linked_previous_request_id: None,
            next_approver_role: None,
            history: vec![event.clone()],
        };
        self.idempotency.insert(attempt_key, (intent_digest, event));
        self.entries.insert(request_id.to_string(), entry.clone());
        Ok(entry)
    }

    /// Reject changed amount or beneficiary against an escalated or already approved request (Z136).
    pub fn verify_approval_binding(
        &self,
        request_id: &PaymentId,
        amount: Money,
        payee_account: &str,
    ) -> Result<(), ProblemDetails> {
        let entry = self
            .entries
            .get(request_id.as_str())
            .ok_or_else(|| not_found("Escalation entry not found"))?;
        if matches!(
            entry.outcome,
            EscalationOutcome::CancelledForReplacement | EscalationOutcome::RejectedWithReason
        ) {
            return Err(conflict(
                "aifina.treasury.escalation_state_conflict",
                "Request is already closed and cannot reuse prior approval",
            ));
        }
        if amount != entry.amount || payee_account.trim() != entry.payee_account.trim() {
            return Err(conflict(
                "aifina.treasury.approval_binding_mismatch",
                "Changed amount or beneficiary invalidates the prior approval; cancel and replace",
            ));
        }
        Ok(())
    }

    /// Reject an escalated or held request with a mandatory reason and zero reserve mutation (Z131).
    #[allow(clippy::too_many_arguments)]
    pub fn reject_with_reason(
        &mut self,
        request_id: &PaymentId,
        attempt_key: &str,
        intent_digest: &str,
        actor_id: ActorId,
        actor_role: &str,
        policy_epoch: u64,
        reason: &str,
    ) -> Result<EscalationEvent, ProblemDetails> {
        require_authorized_role(actor_role)?;
        if let Some(ev) = self.check_replay(attempt_key, intent_digest)? {
            return Ok(ev);
        }
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(invalid("Rejection reason must not be empty"));
        }
        let entry = self
            .entries
            .get_mut(request_id.as_str())
            .ok_or_else(|| not_found("Escalation entry not found"))?;
        if !matches!(
            entry.outcome,
            EscalationOutcome::WaitingCfo | EscalationOutcome::HeldBec
        ) {
            return Err(conflict(
                "aifina.treasury.escalation_state_conflict",
                "Only waiting or held escalations may be rejected",
            ));
        }
        let event = EscalationEvent {
            attempt_key: attempt_key.to_owned(),
            intent_digest: intent_digest.to_owned(),
            actor_id,
            actor_role: actor_role.to_owned(),
            policy_epoch,
            budget_revision_no: entry.budget_revision_no,
            action: "reject".to_owned(),
            outcome: EscalationOutcome::RejectedWithReason,
            overrun: Money::zero(entry.amount.currency),
            reserved_delta: Money::zero(entry.amount.currency),
            reason: Some(reason.to_owned()),
        };
        entry.outcome = EscalationOutcome::RejectedWithReason;
        entry.next_approver_role = None;
        entry.history.push(event.clone());
        self.idempotency.insert(
            attempt_key.to_owned(),
            (intent_digest.to_owned(), event.clone()),
        );
        Ok(event)
    }

    /// Re-review a waiting request against the active budget revision and fresh BEC check (Z132).
    pub fn re_review(
        &mut self,
        budget: &mut BddsBudgetGuard,
        req: ReReviewRequest,
    ) -> Result<EscalationEvent, ProblemDetails> {
        require_authorized_role(&req.actor_role)?;
        if let Some(ev) = self.check_replay(&req.attempt_key, &req.intent_digest)? {
            return Ok(ev);
        }
        let entry = self
            .entries
            .get_mut(req.request_id.as_str())
            .ok_or_else(|| not_found("Escalation entry not found"))?;
        if entry.hold_reason == HoldReason::BecAccountQuarantined || !req.bec_verified {
            return Err(conflict(
                "aifina.bank.bec_account_quarantined",
                "Beneficiary quarantine cannot be bypassed by budget re-review",
            ));
        }
        if entry.outcome != EscalationOutcome::WaitingCfo {
            return Err(conflict(
                "aifina.treasury.escalation_state_conflict",
                "Request is not waiting for CFO re-review",
            ));
        }
        if req.actor_id == entry.initiator_id {
            return Err(ProblemDetails::from_code(
                "aifina.auth.sod_conflict",
                "Request initiator cannot self-approve even under a second role",
            )
            .with_status(403));
        }
        if req.request_amount != entry.amount || req.payee_account != entry.payee_account {
            return Err(conflict(
                "aifina.treasury.approval_binding_mismatch",
                "Changed amount or beneficiary invalidates the prior escalation; cancel and replace",
            ));
        }
        if req.expected_budget_revision_no != req.active_budget_revision_no {
            return Err(conflict(
                "aifina.treasury.budget_revision_conflict",
                format!(
                    "Stale budget revision {} (active {}); refresh queue and compare before approving",
                    req.expected_budget_revision_no, req.active_budget_revision_no
                ),
            ));
        }
        let (_, overrun) = budget.available_and_overrun(entry.amount)?;
        let mut candidate = budget.clone();
        let decision = candidate.reserve(entry.amount)?;
        let (outcome, delta, reason) = if decision == Reservation::EscalatedCfo {
            (
                EscalationOutcome::WaitingCfo,
                Money::zero(entry.amount.currency),
                Some("still_over_budget_limit".to_owned()),
            )
        } else {
            *budget = candidate;
            entry.order_created = true;
            entry.reserve_held = true;
            entry.next_approver_role = None;
            (
                EscalationOutcome::ReReviewApproved,
                entry.amount,
                (decision == Reservation::Signalled).then(|| "budget_overrun_signalled".to_owned()),
            )
        };
        entry.outcome = outcome;
        entry.budget_revision_no = req.active_budget_revision_no;
        let event = EscalationEvent {
            attempt_key: req.attempt_key.clone(),
            intent_digest: req.intent_digest.clone(),
            actor_id: req.actor_id,
            actor_role: req.actor_role,
            policy_epoch: req.policy_epoch,
            budget_revision_no: req.active_budget_revision_no,
            action: "re_review".to_owned(),
            outcome,
            overrun,
            reserved_delta: delta,
            reason,
        };
        entry.history.push(event.clone());
        self.idempotency
            .insert(req.attempt_key, (req.intent_digest, event.clone()));
        Ok(event)
    }

    /// Cancel an approved or waiting request (releasing reserve once) and open a linked replacement (Z136).
    #[allow(clippy::too_many_arguments)]
    pub fn cancel_and_replace(
        &mut self,
        budget: &mut BddsBudgetGuard,
        old_request_id: &PaymentId,
        new_request_id: PaymentId,
        new_amount: Money,
        new_payee_account: impl Into<String>,
        bec_verified: bool,
        actor_id: ActorId,
        actor_role: &str,
        policy_epoch: u64,
        attempt_key: &str,
        intent_digest: &str,
    ) -> Result<EscalationEntry, ProblemDetails> {
        require_authorized_role(actor_role)?;
        if let Some(ev) = self.check_replay(attempt_key, intent_digest)? {
            let entry = self
                .entries
                .get(new_request_id.as_str())
                .cloned()
                .ok_or_else(|| {
                    invalid(format!("Replay missing replacement for {}", ev.attempt_key))
                })?;
            return Ok(entry);
        }
        let new_payee_account = new_payee_account.into();
        let new_payee_trimmed = new_payee_account.trim();
        if new_amount.minor <= 0 || new_payee_trimmed.is_empty() {
            return Err(invalid(
                "Replacement requires a positive amount and non-empty beneficiary account",
            ));
        }
        let old = self
            .entries
            .get_mut(old_request_id.as_str())
            .ok_or_else(|| not_found("Original request not found"))?;
        if matches!(
            old.outcome,
            EscalationOutcome::CancelledForReplacement | EscalationOutcome::RejectedWithReason
        ) {
            return Err(conflict(
                "aifina.treasury.escalation_state_conflict",
                "Cannot cancel and replace a request that is already closed",
            ));
        }
        if new_amount.currency != old.amount.currency {
            return Err(invalid(
                "Replacement currency must match the original request currency",
            ));
        }
        let released = if old.reserve_held {
            budget.release(old.amount)?;
            old.reserve_held = false;
            Money::new(-old.amount.minor, old.amount.currency).map_err(invalid)?
        } else {
            Money::zero(old.amount.currency)
        };
        old.outcome = EscalationOutcome::CancelledForReplacement;
        old.next_approver_role = None;
        let cancel_ev = EscalationEvent {
            attempt_key: attempt_key.to_owned(),
            intent_digest: intent_digest.to_owned(),
            actor_id: actor_id.clone(),
            actor_role: actor_role.to_owned(),
            policy_epoch,
            budget_revision_no: old.budget_revision_no,
            action: "cancel_replace".to_owned(),
            outcome: EscalationOutcome::CancelledForReplacement,
            overrun: Money::zero(old.amount.currency),
            reserved_delta: released,
            reason: Some(format!("replaced_by:{new_request_id}")),
        };
        old.history.push(cancel_ev.clone());
        let initiator_id = old.initiator_id.clone();
        let budget_rev = old.budget_revision_no;

        let new_hold = if bec_verified {
            HoldReason::BudgetLimitExceeded
        } else {
            HoldReason::BecAccountQuarantined
        };
        let (new_outcome, next_role, new_reason) = if bec_verified {
            (
                EscalationOutcome::WaitingCfo,
                Some("cfo".to_owned()),
                Some("replacement_requires_new_approval".to_owned()),
            )
        } else {
            (
                EscalationOutcome::HeldBec,
                Some("security_reviewer".to_owned()),
                Some("bec_account_quarantined".to_owned()),
            )
        };
        let new_entry = EscalationEntry {
            request_id: new_request_id.clone(),
            initiator_id,
            amount: new_amount,
            payee_account: new_payee_trimmed.to_owned(),
            hold_reason: new_hold,
            outcome: new_outcome,
            budget_revision_no: budget_rev,
            order_created: false,
            reserve_held: false,
            linked_previous_request_id: Some(old_request_id.clone()),
            next_approver_role: next_role,
            history: vec![EscalationEvent {
                attempt_key: attempt_key.to_owned(),
                intent_digest: intent_digest.to_owned(),
                actor_id,
                actor_role: actor_role.to_owned(),
                policy_epoch,
                budget_revision_no: budget_rev,
                action: "replacement_created".to_owned(),
                outcome: new_outcome,
                overrun: Money::zero(new_amount.currency),
                reserved_delta: Money::zero(new_amount.currency),
                reason: new_reason,
            }],
        };
        self.idempotency.insert(
            attempt_key.to_owned(),
            (intent_digest.to_owned(), cancel_ev),
        );
        self.entries
            .insert(new_request_id.to_string(), new_entry.clone());
        Ok(new_entry)
    }

    fn check_replay(
        &self,
        attempt_key: &str,
        intent_digest: &str,
    ) -> Result<Option<EscalationEvent>, ProblemDetails> {
        if attempt_key.trim().is_empty() || intent_digest.trim().is_empty() {
            return Err(invalid("Attempt key and intent digest must not be empty"));
        }
        if let Some((saved_digest, saved_event)) = self.idempotency.get(attempt_key) {
            if saved_digest != intent_digest {
                return Err(conflict(
                    "aifina.idempotency.payload_mismatch",
                    "Attempt key was already used with a different escalation payload",
                ));
            }
            return Ok(Some(saved_event.clone()));
        }
        Ok(None)
    }
}

fn conflict(code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(409)
}

fn not_found(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.treasury.escalation_not_found", detail.to_string())
        .with_status(404)
}
