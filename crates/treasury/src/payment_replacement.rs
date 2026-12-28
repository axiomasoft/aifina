//! Payment request replacement closing the prior basis before creating a linked revision (B44).
//!
//! Enforces Z136 & Z137 invariants:
//! - Records replacement proposals separately with canonical JCS intent digest and idempotency key.
//! - Rejects replacement and cancellation while bank transmission is queued or outcome is unknown.
//! - Preserves settled facts on partially paid requests and requires manual remainder review.
//! - Cancels the prior request and releases its outstanding reserve exactly once atomically with
//!   creating the linked replacement draft (or `BecHold` if recipient verification is absent).
//! - Invalidates prior approval decisions even when replacement keeps the identical amount.
//! - Supports rollback toggle disabling new replacements while preserving cancelled→new lineage.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ActorId, Money, PartyId, PaymentId, ProblemDetails, jcs_sha256_hex};
use serde::Serialize;

use crate::{
    bdds_guard::{BddsBudgetGuard, invalid},
    execution_limit_guard::HandoffOutcome,
    payment_request::{PaymentRequestDraft, PaymentRequestService, PaymentRequestState},
};

/// Outcome status of a payment request replacement proposal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReplacementStatus {
    /// Prior request cancelled, reserve released once, linked replacement awaits new approval.
    ReplacedAwaitingApproval,
    /// Transmission already queued or unknown; replacement held for reconciliation.
    PendingReconciliation,
    /// Prior request already has settled debit(s); manual remainder review required.
    RequiresRemainderReview,
}

/// Separate proposal record for replacing a payment request's amount or recipient.
#[derive(Clone, Debug)]
pub struct ReplacementProposal {
    /// Caller idempotency/attempt key.
    pub attempt_key: String,
    /// Source request being replaced.
    pub source_request_id: PaymentId,
    /// Linked ID for the new replacement request.
    pub new_request_id: PaymentId,
    /// Expected optimistic version of `source_request_id`.
    pub expected_revision: i64,
    /// Approval decision ID attached to the prior request (invalidated upon replacement).
    pub prior_approval_id: String,
    /// Proposed payment amount (minor units, exact ISO currency).
    pub new_amount: Money,
    /// Proposed beneficiary party ID.
    pub new_payee_id: PartyId,
    /// Proposed beneficiary bank account (20-digit account string).
    pub new_payee_account: String,
    /// Whether the new beneficiary details have passed independent verification.
    pub payee_verified: bool,
    /// Whether BEC anti-fraud quarantine holds the proposed recipient account.
    pub bec_quarantine_hold: bool,
    /// Actor submitting the replacement proposal.
    pub actor_id: ActorId,
    /// Policy epoch observed at submission.
    pub policy_epoch: u64,
    /// Non-empty business reason for replacement.
    pub reason: String,
}

impl ReplacementProposal {
    /// Canonical SHA-256 digest over RFC 8785 JCS replacement intent fields.
    pub fn intent_digest(&self) -> Result<String, ProblemDetails> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct CanonicalIntent<'a> {
            source_request_id: &'a PaymentId,
            new_request_id: &'a PaymentId,
            expected_revision: i64,
            new_amount: Money,
            new_payee_id: &'a PartyId,
            new_payee_account: &'a str,
            reason: &'a str,
        }
        let hex = jcs_sha256_hex(&CanonicalIntent {
            source_request_id: &self.source_request_id,
            new_request_id: &self.new_request_id,
            expected_revision: self.expected_revision,
            new_amount: self.new_amount,
            new_payee_id: &self.new_payee_id,
            new_payee_account: &self.new_payee_account,
            reason: &self.reason,
        })
        .map_err(invalid)?;
        Ok(format!("sha256:{hex}"))
    }
}

/// Immutable lineage record linking a cancelled request to its replacement draft.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacementLineage {
    /// Stable attempt key used for this replacement.
    pub attempt_key: String,
    /// Canonical intent digest bound to `attempt_key`.
    pub intent_digest: String,
    /// Cancelled source request ID.
    pub source_request_id: PaymentId,
    /// Newly created linked replacement request ID.
    pub new_request_id: PaymentId,
    /// Prior revision before replacement.
    pub source_revision: i64,
    /// New revision assigned to replacement request.
    pub new_revision: i64,
    /// Approval decision invalidated by this replacement.
    pub invalidated_approval_id: String,
    /// Reserve amount released once from the source request.
    pub released_amount: Money,
    /// Resulting state of the replacement request (`DRAFT` or `BEC_HOLD`).
    pub new_state: PaymentRequestState,
    /// Status of the replacement operation.
    pub status: ReplacementStatus,
    /// Actor who submitted the replacement.
    pub actor_id: ActorId,
    /// Policy epoch observed at execution.
    pub policy_epoch: u64,
    /// Business reason preserved for audit history.
    pub reason: String,
}

/// Outcome returned when executing or replaying a replacement proposal.
#[derive(Clone, Debug)]
pub struct ReplacementReceipt {
    /// Recorded lineage entry.
    pub lineage: ReplacementLineage,
    /// Newly created replacement service (absent on replay if caller inspects store).
    pub replacement: Option<PaymentRequestService>,
    /// True when identical `attempt_key` + `intent_digest` was replayed with zero new effects.
    pub replayed: bool,
}

/// Coordinates separate replacement proposals, lock checks, invalidation, and audit lineage.
#[derive(Clone, Debug)]
pub struct PaymentReplacementCoordinator {
    enabled: bool,
    proposals: BTreeMap<String, ReplacementLineage>,
    lineage_by_source: BTreeMap<String, String>,
    invalidated_approvals: BTreeSet<String>,
    revisions: BTreeMap<String, i64>,
    release_count: u64,
}

impl Default for PaymentReplacementCoordinator {
    fn default() -> Self {
        Self::new(true)
    }
}

impl PaymentReplacementCoordinator {
    /// Create a new coordinator. Set `enabled = false` to exercise rollback read-only mode.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            proposals: BTreeMap::new(),
            lineage_by_source: BTreeMap::new(),
            invalidated_approvals: BTreeSet::new(),
            revisions: BTreeMap::new(),
            release_count: 0,
        }
    }

    /// Toggle whether new replacements are accepted (rollback preserves lineage reads).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Number of times a source request reserve was actually released.
    pub fn release_count(&self) -> u64 {
        self.release_count
    }

    /// Look up the committed lineage for a source request ID (works during rollback).
    pub fn lineage_for_source(&self, source_request_id: &PaymentId) -> Option<&ReplacementLineage> {
        let key = self.lineage_by_source.get(source_request_id.as_str())?;
        self.proposals.get(key)
    }

    /// Reject any attempt to reuse an approval decision invalidated by a prior replacement.
    pub fn ensure_approval_valid(&self, approval_id: &str) -> Result<(), ProblemDetails> {
        if self.invalidated_approvals.contains(approval_id) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.approval_invalidated",
                "Prior approval is invalid after request cancellation or replacement",
            )
            .with_status(403));
        }
        Ok(())
    }

    /// Atomically validate lock conditions, close the prior basis, release its reserve once,
    /// invalidate its approval, and create a linked replacement awaiting fresh approval.
    pub fn replace(
        &mut self,
        source: &mut PaymentRequestService,
        budget: &mut BddsBudgetGuard,
        handoff_outcome: Option<HandoffOutcome>,
        proposal: ReplacementProposal,
    ) -> Result<ReplacementReceipt, ProblemDetails> {
        if proposal.attempt_key.trim().is_empty()
            || proposal.reason.trim().is_empty()
            || proposal.new_payee_account.trim().is_empty()
            || proposal.new_amount.minor <= 0
            || proposal.expected_revision < 1
        {
            return Err(invalid(
                "Replacement requires attempt key, reason, positive amount, valid account, and revision",
            ));
        }
        let digest = proposal.intent_digest()?;

        // Idempotent replay / payload mismatch check before rollback gate so prior outcomes remain readable.
        if let Some(existing) = self.proposals.get(&proposal.attempt_key) {
            if existing.intent_digest != digest {
                return Err(ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "Idempotency key was already committed with a different replacement payload",
                )
                .with_status(409));
            }
            return Ok(ReplacementReceipt {
                lineage: existing.clone(),
                replacement: None,
                replayed: true,
            });
        }

        if !self.enabled {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.replacement_disabled",
                "Payment replacement is disabled; existing lineage remains readable",
            )
            .with_status(503));
        }

        if proposal.source_request_id != source.draft().id {
            return Err(invalid("Proposal source ID does not match loaded request"));
        }
        if proposal.new_request_id == source.draft().id {
            return Err(invalid("Replacement must use a distinct request ID"));
        }

        // Check optimistic concurrency against last known confirmed revision.
        let current_rev = *self.revisions.get(source.draft().id.as_str()).unwrap_or(&1);
        if current_rev != proposal.expected_revision {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.revision_conflict",
                format!(
                    "Stale revision {} (current confirmed version is {current_rev})",
                    proposal.expected_revision
                ),
            )
            .with_status(409));
        }

        // Block replacement whenever bank transmission has started or outcome is unknown.
        if matches!(
            handoff_outcome,
            Some(
                HandoffOutcome::Queued
                    | HandoffOutcome::UnknownOutcome
                    | HandoffOutcome::PartiallySettled
                    | HandoffOutcome::Settled
            )
        ) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.transmission_in_flight",
                "Cannot replace or cancel while bank transmission is queued or outcome is unknown",
            )
            .with_status(409));
        }

        // Preserve partial payments and require explicit remainder review.
        if source.paid().minor > 0
            || matches!(
                source.state(),
                PaymentRequestState::PartiallyPaid | PaymentRequestState::Paid
            )
        {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.partial_payment_requires_review",
                "Partially or fully paid request cannot be replaced automatically; preserve settled fact and review remainder",
            )
            .with_status(409));
        }

        if self
            .lineage_by_source
            .contains_key(source.draft().id.as_str())
        {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.already_replaced",
                "Source request already has a linked replacement",
            )
            .with_status(409));
        }

        // Compute releasable reserve only when source holds an active reservation.
        let releasable = match source.state() {
            PaymentRequestState::ApprovedInCalendar => source.draft().amount,
            _ => Money::zero(source.draft().amount.currency),
        };

        // Hold replacement in BEC quarantine if recipient changed or lacks independent verification.
        let needs_hold = proposal.bec_quarantine_hold || !proposal.payee_verified;
        let next_draft = PaymentRequestDraft {
            org_id: source.draft().org_id.clone(),
            id: proposal.new_request_id.clone(),
            limit_id: source.draft().limit_id.clone(),
            initiator: proposal.actor_id.clone(),
            payer_account_id: source.draft().payer_account_id.clone(),
            payee_id: proposal.new_payee_id.clone(),
            payee_account: proposal.new_payee_account.clone(),
            earmarked_contract: source.draft().earmarked_contract.clone(),
            planned_day: source.draft().planned_day,
            statutory_priority_21: source.draft().statutory_priority_21,
            priority_bucket: source.draft().priority_bucket,
            amount: proposal.new_amount,
        };
        // Validate replacement draft BEFORE mutating source/budget so failure is atomic.
        let replacement = PaymentRequestService::new(
            next_draft,
            &source.draft().org_id,
            &proposal.actor_id,
            needs_hold,
        )?;

        // Atomically close prior request & release its reserve exactly once.
        source.cancel(budget)?;
        if releasable.minor > 0 {
            self.release_count += 1;
        }
        if !proposal.prior_approval_id.trim().is_empty() {
            self.invalidated_approvals
                .insert(proposal.prior_approval_id.clone());
        }
        let next_rev = current_rev + 1;
        self.revisions
            .insert(source.draft().id.as_str().to_owned(), next_rev);
        self.revisions
            .insert(proposal.new_request_id.as_str().to_owned(), 1);

        let lineage = ReplacementLineage {
            attempt_key: proposal.attempt_key.clone(),
            intent_digest: digest,
            source_request_id: proposal.source_request_id,
            new_request_id: proposal.new_request_id,
            source_revision: current_rev,
            new_revision: 1,
            invalidated_approval_id: proposal.prior_approval_id,
            released_amount: releasable,
            new_state: replacement.state(),
            status: ReplacementStatus::ReplacedAwaitingApproval,
            actor_id: proposal.actor_id,
            policy_epoch: proposal.policy_epoch,
            reason: proposal.reason,
        };
        self.lineage_by_source.insert(
            lineage.source_request_id.as_str().to_owned(),
            proposal.attempt_key.clone(),
        );
        self.proposals.insert(proposal.attempt_key, lineage.clone());

        Ok(ReplacementReceipt {
            lineage,
            replacement: Some(replacement),
            replayed: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bdds_guard::LimitPolicy,
        budget_limits::{BudgetKind, BudgetLimitPool},
        dedup::{StatementDedupEngine, StatementScope},
        execution_limit_guard::{ExecutionLimitGuard, HandoffRequest},
    };
    use aifina_authz::adaptive_sod::{
        AdaptiveSodEngine, InMemorySodAuditSink, SodExecutionContext, SodGovernanceMode,
    };
    use aifina_core::{ActorKind, BusinessDate, CurrencyCode, OrgId, PrefixedUlid};
    use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry};
    use std::time::Instant;

    fn rub(n: i64) -> Money {
        Money::new(n, CurrencyCode::RUB).expect("valid RUB money")
    }

    fn base_fixture() -> (
        OrgId,
        ActorId,
        ActorId,
        PrefixedUlid,
        PaymentRequestService,
        BddsBudgetGuard,
    ) {
        let org = OrgId::from_parts(1, 0, 1);
        let maker = ActorId::from_parts(1, 0, 1);
        let checker = ActorId::from_parts(1, 0, 2);
        let limit_id = PrefixedUlid::from_parts("lim", 1, 0, 1).expect("limit id");
        let draft = PaymentRequestDraft {
            org_id: org.clone(),
            id: PaymentId::from_parts(1, 0, 1),
            limit_id: limit_id.clone(),
            initiator: maker.clone(),
            payer_account_id: PrefixedUlid::from_parts("bnk", 1, 0, 1).expect("bnk"),
            payee_id: PartyId::from_parts(1, 0, 1),
            payee_account: "40702810000000000001".into(),
            earmarked_contract: None,
            planned_day: BusinessDate::new(2026, 12, 25).expect("date"),
            statutory_priority_21: 5,
            priority_bucket: 1,
            amount: rub(2_000_000),
        };
        let mut budget = BddsBudgetGuard::new(
            org.clone(),
            limit_id.clone(),
            rub(10_000_000),
            rub(9_000_000),
            rub(0),
            LimitPolicy::Signal,
        )
        .expect("budget");
        let mut req = PaymentRequestService::new(draft, &org, &maker, false).expect("req");
        let mut sod = SodExecutionContext::new(
            org.clone(),
            checker.to_string(),
            "treasury.payment_request.approve",
            "trs_payment_request",
            req.draft().id.to_string(),
            100,
        );
        sod.mode = Some(SodGovernanceMode::SoloFasttrack);
        let mut engine = AdaptiveSodEngine::default();
        let mut audit = InMemorySodAuditSink::default();
        req.approve(&mut budget, &mut engine, &sod, None, &mut audit)
            .expect("approved in Z130");
        assert_eq!(budget.balances().0, rub(11_000_000));
        (org, maker, checker, limit_id, req, budget)
    }

    #[test]
    fn z136_replace_amount_and_recipient_release_once_and_invalidate_old_approval() {
        let (_org, maker, _checker, _lim, mut req, mut budget) = base_fixture();
        let mut coord = PaymentReplacementCoordinator::default();
        let new_id = PaymentId::from_parts(1, 0, 2);
        let proposal = ReplacementProposal {
            attempt_key: "att_rep_z136_1".into(),
            source_request_id: req.draft().id.clone(),
            new_request_id: new_id.clone(),
            expected_revision: 1,
            prior_approval_id: "apr_z130_old".into(),
            new_amount: rub(2_100_000),
            new_payee_id: req.draft().payee_id.clone(),
            new_payee_account: req.draft().payee_account.clone(),
            payee_verified: true,
            bec_quarantine_hold: false,
            actor_id: maker.clone(),
            policy_epoch: 7,
            reason: "amount changed before bank handoff".into(),
        };

        // First commit releases 2_000_000 once and creates linked Draft awaiting new approval.
        let rec = coord
            .replace(&mut req, &mut budget, None, proposal.clone())
            .expect("replace succeeds");
        assert!(!rec.replayed);
        assert_eq!(req.state(), PaymentRequestState::Cancelled);
        assert_eq!(budget.balances().0, rub(9_000_000));
        assert_eq!(coord.release_count(), 1);
        assert_eq!(
            rec.replacement.as_ref().map(PaymentRequestService::state),
            Some(PaymentRequestState::Draft)
        );
        assert_eq!(
            coord
                .ensure_approval_valid("apr_z130_old")
                .err()
                .map(|e| e.status),
            Some(403)
        );

        // Idempotent replay produces zero extra reserve releases.
        let started = Instant::now();
        let replay = coord
            .replace(&mut req, &mut budget, None, proposal.clone())
            .expect("idempotent replay");
        let elapsed = started.elapsed().as_secs_f64();
        eprintln!("B44_Z136_RECOVERY_SECS={elapsed:.6}");
        assert!(replay.replayed);
        assert_eq!(coord.release_count(), 1);
        assert_eq!(budget.balances().0, rub(9_000_000));

        // Same attempt key with mutated body (different recipient) -> 409 mismatch.
        let mut tampered = proposal;
        tampered.new_payee_account = "40702810000000000099".into();
        assert_eq!(
            coord
                .replace(&mut req, &mut budget, None, tampered)
                .err()
                .map(|e| e.status),
            Some(409)
        );

        // Recipient-only replacement (same amount 2_000_000) without payee verification -> BecHold + invalidates old approval.
        let (_org2, maker2, _c2, _lim2, mut req2, mut budget2) = base_fixture();
        let req2_id = req2.draft().id.clone();
        let req2_payee_id = req2.draft().payee_id.clone();
        let req2_payee_account = req2.draft().payee_account.clone();
        let mut coord2 = PaymentReplacementCoordinator::default();
        let rec2 = coord2
            .replace(
                &mut req2,
                &mut budget2,
                None,
                ReplacementProposal {
                    attempt_key: "att_rep_z136_payee".into(),
                    source_request_id: req2_id.clone(),
                    new_request_id: PaymentId::from_parts(1, 0, 3),
                    expected_revision: 1,
                    prior_approval_id: "apr_z130_same_amt".into(),
                    new_amount: rub(2_000_000),
                    new_payee_id: PartyId::from_parts(1, 0, 9),
                    new_payee_account: "40702810000000000099".into(),
                    payee_verified: false,
                    bec_quarantine_hold: true,
                    actor_id: maker2,
                    policy_epoch: 7,
                    reason: "recipient changed with identical amount".into(),
                },
            )
            .expect("recipient replace goes to BecHold");
        assert_eq!(
            rec2.replacement.as_ref().map(PaymentRequestService::state),
            Some(PaymentRequestState::BecHold)
        );
        assert_eq!(
            coord2
                .ensure_approval_valid("apr_z130_same_amt")
                .err()
                .map(|e| e.status),
            Some(403)
        );

        // Rollback toggle rejects new replacements (503) while keeping lineage readable.
        coord.set_enabled(false);
        assert!(coord.lineage_for_source(&req.draft().id).is_some());
        assert_eq!(
            coord
                .replace(
                    &mut req2,
                    &mut budget2,
                    None,
                    ReplacementProposal {
                        attempt_key: "att_rep_rollback".into(),
                        source_request_id: req2_id,
                        new_request_id: PaymentId::from_parts(1, 0, 4),
                        expected_revision: 1,
                        prior_approval_id: "apr_rb".into(),
                        new_amount: rub(2_000_000),
                        new_payee_id: req2_payee_id,
                        new_payee_account: req2_payee_account,
                        payee_verified: true,
                        bec_quarantine_hold: false,
                        actor_id: maker,
                        policy_epoch: 8,
                        reason: "rollback probe".into(),
                    },
                )
                .err()
                .map(|e| e.status),
            Some(503)
        );
    }

    #[test]
    fn z137_blocks_ai_blocks_cancel_and_replace_during_unknown_and_releases_once_on_reject() {
        let (org, maker, _checker, limit_id, mut req, mut budget) = base_fixture();
        let pool = BudgetLimitPool::new(
            org.clone(),
            BudgetKind::Bdds,
            "2026-12",
            limit_id.clone(),
            rub(10_000_000),
            rub(8_000_000),
            LimitPolicy::Signal,
        )
        .expect("pool")
        .with_opening_balances(rub(11_000_000), rub(1_000_000), rub(6_000_000))
        .expect("opening balances");
        let mut guard = ExecutionLimitGuard::new(pool);

        // AI assistant cannot hand off unsigned draft.
        let ai_err = guard
            .authorize_handoff(
                HandoffRequest {
                    attempt_key: "att_z137_ai".into(),
                    intent_digest: "sha256:ai".into(),
                    order_id: req.draft().id.clone(),
                    order_version: 1,
                    actor_id: maker.clone(),
                    actor_kind: ActorKind::Ai,
                    policy_epoch: 7,
                    amount: rub(2_000_000),
                    expires_at_ms: 10_000,
                },
                1_000,
            )
            .err()
            .map(|e| e.status);
        assert_eq!(ai_err, Some(403));

        // Human gets one active handoff job; dropped response -> UnknownOutcome.
        guard
            .authorize_handoff(
                HandoffRequest {
                    attempt_key: "att_z137_human".into(),
                    intent_digest: "sha256:human".into(),
                    order_id: req.draft().id.clone(),
                    order_version: 1,
                    actor_id: maker.clone(),
                    actor_kind: ActorKind::Human,
                    policy_epoch: 7,
                    amount: rub(2_000_000),
                    expires_at_ms: 10_000,
                },
                1_000,
            )
            .expect("human handoff reserved");
        let unknown = guard
            .mark_outcome_unknown("att_z137_human", "queue response dropped")
            .expect("marked unknown");
        assert_eq!(unknown.outcome, HandoffOutcome::UnknownOutcome);
        assert!(unknown.reconcile_required);

        // Cancel AND replace are both blocked while outcome is unknown.
        assert_eq!(
            guard
                .cancel_before_handoff("att_z137_human", "try cancel")
                .err()
                .map(|e| e.status),
            Some(409)
        );
        let mut coord = PaymentReplacementCoordinator::default();
        let req_id = req.draft().id.clone();
        let req_payee_id = req.draft().payee_id.clone();
        let req_payee_account = req.draft().payee_account.clone();
        assert_eq!(
            coord
                .replace(
                    &mut req,
                    &mut budget,
                    Some(unknown.outcome),
                    ReplacementProposal {
                        attempt_key: "att_z137_rep_blocked".into(),
                        source_request_id: req_id.clone(),
                        new_request_id: PaymentId::from_parts(1, 0, 5),
                        expected_revision: 1,
                        prior_approval_id: "apr_z137".into(),
                        new_amount: rub(2_000_000),
                        new_payee_id: req_payee_id.clone(),
                        new_payee_account: req_payee_account.clone(),
                        payee_verified: true,
                        bec_quarantine_hold: false,
                        actor_id: maker.clone(),
                        policy_epoch: 7,
                        reason: "attempt replace during unknown".into(),
                    },
                )
                .err()
                .map(|e| e.status),
            Some(409)
        );

        // Late terminal bank rejection releases execution reserve exactly once; zero debits settled.
        let rej = guard
            .release_after_confirmed_rejection("att_z137_human", "bank rejected: invalid BIC")
            .expect("release once");
        assert_eq!(rej.outcome, HandoffOutcome::TerminalRejected);
        assert_eq!(guard.balances().2, rub(1_000_000));
        assert_eq!(guard.balances().3, rub(6_000_000));
        guard
            .release_after_confirmed_rejection("att_z137_human", "bank rejected replay")
            .expect("idempotent release replay");
        assert_eq!(guard.balances().2, rub(1_000_000));

        // Partial payment preserves settled fact and blocks automatic replacement.
        let scope = StatementScope {
            org: org.clone(),
            account: req.draft().payer_account_id.clone(),
        };
        let row_id = PrefixedUlid::from_parts("txn", 1, 0, 99).expect("txn");
        let entry = RawBankStatementEntry {
            external_entry_id: "partial-1".into(),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status: BankStatementEntryStatus::PostedSettled,
            booking_date: req.draft().planned_day,
            amount: rub(500_000),
            is_credit: false,
            counterparty_name: String::new(),
            counterparty_inn: String::new(),
            purpose: String::new(),
            occurrence_seq: 0,
        };
        let settled =
            StatementDedupEngine::merge(&scope, &[], &[entry], || row_id.clone()).expect("merge");
        req.settle(&mut budget, &settled[0])
            .expect("partial settle");
        assert_eq!(req.paid(), rub(500_000));
        assert_eq!(
            coord
                .replace(
                    &mut req,
                    &mut budget,
                    Some(HandoffOutcome::TerminalRejected),
                    ReplacementProposal {
                        attempt_key: "att_partial_blocked".into(),
                        source_request_id: req_id,
                        new_request_id: PaymentId::from_parts(1, 0, 6),
                        expected_revision: 1,
                        prior_approval_id: "apr_partial".into(),
                        new_amount: rub(1_500_000),
                        new_payee_id: req_payee_id,
                        new_payee_account: req_payee_account,
                        payee_verified: true,
                        bec_quarantine_hold: false,
                        actor_id: maker,
                        policy_epoch: 7,
                        reason: "replace after partial debit".into(),
                    },
                )
                .err()
                .map(|e| e.code),
            Some("aifina.treasury.partial_payment_requires_review".into())
        );
    }
}
