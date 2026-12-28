//! B41 integration tests: escalation decision, re-review, and replacement (Z131, Z132, Z136).
#![forbid(unsafe_code)]

use aifina_core::{ActorId, CurrencyCode, Money, OrgId, PaymentId, PrefixedUlid};
use aifina_treasury::{
    bdds_guard::{BddsBudgetGuard, LimitPolicy},
    escalation_decision::{EscalationOutcome, EscalationService, HoldReason, ReReviewRequest},
};

type Check<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ORG: &str = "org_01J00000000000000000000001";
const LINE: &str = "bgl_01J00000000000000000000001";
const INITIATOR: &str = "usr_01J00000000000000000000001";
const CFO: &str = "usr_01J00000000000000000000002";
const PAY_1: &str = "pay_01J00000000000000000000001";
const PAY_2: &str = "pay_01J00000000000000000000002";
const PAYEE_A: &str = "40702810200000000002";
const PAYEE_B: &str = "40702810200000000009";
const D1: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const D2: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
const D3: &str = "sha256:3333333333333333333333333333333333333333333333333333333333333333";
const D4: &str = "sha256:4444444444444444444444444444444444444444444444444444444444444444";

fn rub(minor: i64) -> Check<Money> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn guard(limit_minor: i64, reserved_minor: i64, policy: LimitPolicy) -> Check<BddsBudgetGuard> {
    Ok(BddsBudgetGuard::new(
        OrgId::parse(ORG)?,
        PrefixedUlid::parse_with_prefix("bgl", LINE)?,
        rub(limit_minor)?,
        rub(reserved_minor)?,
        rub(0)?,
        policy,
    )?)
}

#[test]
fn z131_reject_escalation_keeps_reserve_zero_orders_and_replays_reason() -> Check {
    let mut svc = EscalationService::default();
    let req_id = PaymentId::parse(PAY_1)?;
    let init = ActorId::parse(INITIATOR)?;
    let cfo = ActorId::parse(CFO)?;
    let budget = guard(10_000_000, 9_000_000, LimitPolicy::BlockingEscalate)?;

    let stop = svc.record_initial_stop(
        req_id.clone(),
        init,
        rub(2_000_000)?,
        PAYEE_A,
        HoldReason::BudgetLimitExceeded,
        1,
        rub(1_000_000)?,
        7,
        "k-stop-131",
        D1,
    )?;
    assert_eq!(stop.outcome, EscalationOutcome::WaitingCfo);
    assert_eq!(stop.next_approver_role.as_deref(), Some("cfo"));
    assert!(!stop.order_created);
    assert_eq!(budget.balances().0, rub(9_000_000)?);

    // Empty reason is rejected.
    assert!(
        svc.reject_with_reason(&req_id, "k-rej-empty", D2, cfo.clone(), "cfo", 7, "   ")
            .is_err()
    );

    // Reject with reason keeps reserve 9000000 and zero orders.
    let rej = svc.reject_with_reason(
        &req_id,
        "k-rej-131",
        D2,
        cfo.clone(),
        "cfo",
        7,
        "over_limit_denied",
    )?;
    assert_eq!(rej.outcome, EscalationOutcome::RejectedWithReason);
    assert_eq!(rej.reserved_delta, rub(0)?);
    assert_eq!(rej.reason.as_deref(), Some("over_limit_denied"));
    assert_eq!(budget.balances().0, rub(9_000_000)?);

    // Replay returns the identical rejection without duplicating history.
    let replay =
        svc.reject_with_reason(&req_id, "k-rej-131", D2, cfo, "cfo", 7, "over_limit_denied")?;
    assert_eq!(replay, rej);
    let entry = svc.get(&req_id).ok_or("missing entry")?;
    assert_eq!(entry.history.len(), 2);
    assert!(!entry.order_created);
    assert!(!entry.reserve_held);
    Ok(())
}

#[test]
fn z132_rereview_blocks_stale_and_self_approval_then_approves_on_new_limit() -> Check {
    let mut svc = EscalationService::default();
    let req_id = PaymentId::parse(PAY_1)?;
    let init = ActorId::parse(INITIATOR)?;
    let cfo = ActorId::parse(CFO)?;

    let _ = svc.record_initial_stop(
        req_id.clone(),
        init.clone(),
        rub(2_000_000)?,
        PAYEE_A,
        HoldReason::BudgetLimitExceeded,
        1,
        rub(1_000_000)?,
        7,
        "k-stop-132",
        D1,
    )?;

    // 1. Stale revision (expected 1, active 2) fails with 409 and keeps WaitingCfo.
    let mut budget_v2 = guard(11_000_000, 9_000_000, LimitPolicy::BlockingEscalate)?;
    let stale_err = svc
        .re_review(
            &mut budget_v2,
            ReReviewRequest {
                request_id: req_id.clone(),
                attempt_key: "k-stale".into(),
                intent_digest: D2.into(),
                actor_id: cfo.clone(),
                actor_role: "cfo".into(),
                policy_epoch: 7,
                expected_budget_revision_no: 1,
                active_budget_revision_no: 2,
                request_amount: rub(2_000_000)?,
                payee_account: PAYEE_A.into(),
                bec_verified: true,
            },
        )
        .err()
        .ok_or("expected stale revision conflict")?;
    assert_eq!(stale_err.status, 409);
    assert_eq!(stale_err.code, "aifina.treasury.budget_revision_conflict");
    assert_eq!(budget_v2.balances().0, rub(9_000_000)?);

    // 2. Initiator trying to self-approve under a second role ("cfo") is denied (403).
    let self_err = svc
        .re_review(
            &mut budget_v2,
            ReReviewRequest {
                request_id: req_id.clone(),
                attempt_key: "k-self".into(),
                intent_digest: D2.into(),
                actor_id: init,
                actor_role: "cfo".into(),
                policy_epoch: 7,
                expected_budget_revision_no: 2,
                active_budget_revision_no: 2,
                request_amount: rub(2_000_000)?,
                payee_account: PAYEE_A.into(),
                bec_verified: true,
            },
        )
        .err()
        .ok_or("expected self approval denial")?;
    assert_eq!(self_err.status, 403);
    assert_eq!(self_err.code, "aifina.auth.sod_conflict");
    assert_eq!(budget_v2.balances().0, rub(9_000_000)?);

    // 3. Unverified payee cannot bypass BEC quarantine even on raised limit.
    let bec_err = svc
        .re_review(
            &mut budget_v2,
            ReReviewRequest {
                request_id: req_id.clone(),
                attempt_key: "k-bec".into(),
                intent_digest: D2.into(),
                actor_id: cfo.clone(),
                actor_role: "cfo".into(),
                policy_epoch: 7,
                expected_budget_revision_no: 2,
                active_budget_revision_no: 2,
                request_amount: rub(2_000_000)?,
                payee_account: PAYEE_A.into(),
                bec_verified: false,
            },
        )
        .err()
        .ok_or("expected BEC quarantine error")?;
    assert_eq!(bec_err.code, "aifina.bank.bec_account_quarantined");

    // 4. Independent CFO while limit is still insufficient stays WaitingCfo.
    let mut still_short = guard(10_500_000, 9_000_000, LimitPolicy::BlockingEscalate)?;
    let wait_ev = svc.re_review(
        &mut still_short,
        ReReviewRequest {
            request_id: req_id.clone(),
            attempt_key: "k-still-over".into(),
            intent_digest: D2.into(),
            actor_id: cfo.clone(),
            actor_role: "cfo".into(),
            policy_epoch: 7,
            expected_budget_revision_no: 2,
            active_budget_revision_no: 2,
            request_amount: rub(2_000_000)?,
            payee_account: PAYEE_A.into(),
            bec_verified: true,
        },
    )?;
    assert_eq!(wait_ev.outcome, EscalationOutcome::WaitingCfo);
    assert_eq!(wait_ev.reserved_delta, rub(0)?);
    assert_eq!(still_short.balances().0, rub(9_000_000)?);

    // 5. Independent CFO approves on revision 2 with sufficient limit 11000000.
    let ok_ev = svc.re_review(
        &mut budget_v2,
        ReReviewRequest {
            request_id: req_id.clone(),
            attempt_key: "k-approve-v2".into(),
            intent_digest: D3.into(),
            actor_id: cfo,
            actor_role: "cfo".into(),
            policy_epoch: 7,
            expected_budget_revision_no: 2,
            active_budget_revision_no: 2,
            request_amount: rub(2_000_000)?,
            payee_account: PAYEE_A.into(),
            bec_verified: true,
        },
    )?;
    assert_eq!(ok_ev.outcome, EscalationOutcome::ReReviewApproved);
    assert_eq!(ok_ev.reserved_delta, rub(2_000_000)?);
    assert_eq!(budget_v2.balances().0, rub(11_000_000)?);
    let entry = svc.get(&req_id).ok_or("missing entry")?;
    assert!(entry.order_created);
    assert!(entry.reserve_held);
    // History retains initial stop, still-over check, and final v2 approval.
    assert_eq!(entry.history.len(), 3);
    assert_eq!(entry.history[0].action, "initial_stop");
    assert_eq!(
        entry.history[1].reason.as_deref(),
        Some("still_over_budget_limit")
    );
    assert_eq!(entry.history[2].budget_revision_no, 2);
    Ok(())
}

#[test]
fn z136_change_amount_or_payee_invalidates_approval_and_releases_once() -> Check {
    let mut svc = EscalationService::default();
    let old_id = PaymentId::parse(PAY_1)?;
    let new_id = PaymentId::parse(PAY_2)?;
    let init = ActorId::parse(INITIATOR)?;
    let cfo = ActorId::parse(CFO)?;
    let mut budget = guard(11_000_000, 9_000_000, LimitPolicy::BlockingEscalate)?;

    let _ = svc.record_initial_stop(
        old_id.clone(),
        init,
        rub(2_000_000)?,
        PAYEE_A,
        HoldReason::BudgetLimitExceeded,
        1,
        rub(1_000_000)?,
        7,
        "k-stop-136",
        D1,
    )?;

    // Changing amount or payee before approval fails binding check.
    let amt_err = svc
        .re_review(
            &mut budget,
            ReReviewRequest {
                request_id: old_id.clone(),
                attempt_key: "k-amt-change".into(),
                intent_digest: D2.into(),
                actor_id: cfo.clone(),
                actor_role: "cfo".into(),
                policy_epoch: 7,
                expected_budget_revision_no: 2,
                active_budget_revision_no: 2,
                request_amount: rub(2_100_000)?,
                payee_account: PAYEE_A.into(),
                bec_verified: true,
            },
        )
        .err()
        .ok_or("expected amount binding mismatch")?;
    assert_eq!(amt_err.code, "aifina.treasury.approval_binding_mismatch");

    let payee_err = svc
        .re_review(
            &mut budget,
            ReReviewRequest {
                request_id: old_id.clone(),
                attempt_key: "k-payee-change".into(),
                intent_digest: D2.into(),
                actor_id: cfo.clone(),
                actor_role: "cfo".into(),
                policy_epoch: 7,
                expected_budget_revision_no: 2,
                active_budget_revision_no: 2,
                request_amount: rub(2_000_000)?,
                payee_account: PAYEE_B.into(),
                bec_verified: true,
            },
        )
        .err()
        .ok_or("expected payee binding mismatch")?;
    assert_eq!(payee_err.code, "aifina.treasury.approval_binding_mismatch");

    // Approve original request (reserves 2000000 -> 11000000).
    let _ = svc.re_review(
        &mut budget,
        ReReviewRequest {
            request_id: old_id.clone(),
            attempt_key: "k-orig-ok".into(),
            intent_digest: D3.into(),
            actor_id: cfo.clone(),
            actor_role: "cfo".into(),
            policy_epoch: 7,
            expected_budget_revision_no: 2,
            active_budget_revision_no: 2,
            request_amount: rub(2_000_000)?,
            payee_account: PAYEE_A.into(),
            bec_verified: true,
        },
    )?;
    assert_eq!(budget.balances().0, rub(11_000_000)?);

    // Reusing attempt key with different body fails with 409 payload mismatch.
    let conflict_err = svc
        .re_review(
            &mut budget,
            ReReviewRequest {
                request_id: old_id.clone(),
                attempt_key: "k-orig-ok".into(),
                intent_digest: D4.into(),
                actor_id: cfo.clone(),
                actor_role: "cfo".into(),
                policy_epoch: 7,
                expected_budget_revision_no: 2,
                active_budget_revision_no: 2,
                request_amount: rub(2_100_000)?,
                payee_account: PAYEE_A.into(),
                bec_verified: true,
            },
        )
        .err()
        .ok_or("expected idempotency conflict")?;
    assert_eq!(conflict_err.code, "aifina.idempotency.payload_mismatch");

    // Cancel old (releasing 2000000 once -> 9000000) and replace with unverified payee -> HeldBec.
    let replacement = svc.cancel_and_replace(
        &mut budget,
        &old_id,
        new_id.clone(),
        rub(2_100_000)?,
        PAYEE_B,
        false,
        cfo.clone(),
        "cfo",
        7,
        "k-replace-136",
        D4,
    )?;
    assert_eq!(budget.balances().0, rub(9_000_000)?);
    assert_eq!(replacement.outcome, EscalationOutcome::HeldBec);
    assert_eq!(replacement.linked_previous_request_id, Some(old_id));
    assert!(!replacement.order_created);

    // Replay cancel_and_replace does NOT release a second time.
    let _ = svc.cancel_and_replace(
        &mut budget,
        &PaymentId::parse(PAY_1)?,
        new_id,
        rub(2_100_000)?,
        PAYEE_B,
        false,
        cfo,
        "cfo",
        7,
        "k-replace-136",
        D4,
    )?;
    assert_eq!(budget.balances().0, rub(9_000_000)?);
    Ok(())
}

#[test]
fn b41_role_terminal_validation_and_z136_after_z130_signal() -> Check {
    let mut svc = EscalationService::default();
    let req_id = PaymentId::parse(PAY_1)?;
    let repl_id = PaymentId::parse(PAY_2)?;
    let init = ActorId::parse(INITIATOR)?;
    let cfo = ActorId::parse(CFO)?;
    let mut budget = guard(10_000_000, 9_000_000, LimitPolicy::Signal)?;

    // Z130 Signal approval: reserves 2000000 (9M -> 11M) with overrun 1M and one draft order.
    let res = budget.reserve(rub(2_000_000)?)?;
    assert_eq!(res, aifina_treasury::bdds_guard::Reservation::Signalled);
    let signal_entry = svc.record_signal_approval(
        req_id.clone(),
        init.clone(),
        cfo.clone(),
        "cfo",
        rub(2_000_000)?,
        PAYEE_A,
        1,
        rub(1_000_000)?,
        7,
        "k-z130-signal",
        D1,
    )?;
    assert_eq!(signal_entry.outcome, EscalationOutcome::ApprovedSignal);
    assert!(signal_entry.order_created);
    assert!(signal_entry.reserve_held);
    assert_eq!(budget.balances().0, rub(11_000_000)?);

    // Z136 after Z130 Signal: changing amount (2100000) or payee (PAYEE_B) invalidates approval.
    let amt_err = svc
        .verify_approval_binding(&req_id, rub(2_100_000)?, PAYEE_A)
        .err()
        .ok_or("expected amount mismatch after Z130 Signal")?;
    assert_eq!(amt_err.status, 409);
    assert_eq!(amt_err.code, "aifina.treasury.approval_binding_mismatch");

    let payee_err = svc
        .verify_approval_binding(&req_id, rub(2_000_000)?, PAYEE_B)
        .err()
        .ok_or("expected payee mismatch after Z130 Signal")?;
    assert_eq!(payee_err.status, 409);
    assert_eq!(payee_err.code, "aifina.treasury.approval_binding_mismatch");

    // Unauthorized roles (empty, viewer, initiator) are rejected 403 on all operations.
    for bad_role in ["", "viewer", "initiator"] {
        let rej_err = svc
            .reject_with_reason(
                &req_id,
                "k-bad-role-rej",
                D2,
                cfo.clone(),
                bad_role,
                7,
                "nope",
            )
            .err()
            .ok_or("expected 403 on reject")?;
        assert_eq!(rej_err.status, 403);
        let rr_err = svc
            .re_review(
                &mut budget,
                ReReviewRequest {
                    request_id: req_id.clone(),
                    attempt_key: "k-bad-role-rr".into(),
                    intent_digest: D2.into(),
                    actor_id: cfo.clone(),
                    actor_role: bad_role.into(),
                    policy_epoch: 7,
                    expected_budget_revision_no: 1,
                    active_budget_revision_no: 1,
                    request_amount: rub(2_000_000)?,
                    payee_account: PAYEE_A.into(),
                    bec_verified: true,
                },
            )
            .err()
            .ok_or("expected 403 on re_review")?;
        assert_eq!(rr_err.status, 403);
        let cr_err = svc
            .cancel_and_replace(
                &mut budget,
                &req_id,
                repl_id.clone(),
                rub(2_100_000)?,
                PAYEE_B,
                true,
                cfo.clone(),
                bad_role,
                7,
                "k-bad-role-cr",
                D3,
            )
            .err()
            .ok_or("expected 403 on cancel_and_replace")?;
        assert_eq!(cr_err.status, 403);
    }

    // Invalid replacement amount (<= 0), currency mismatch (USD), and blank payee account fail 422.
    let zero_err = svc
        .cancel_and_replace(
            &mut budget,
            &req_id,
            repl_id.clone(),
            rub(0)?,
            PAYEE_B,
            true,
            cfo.clone(),
            "cfo",
            7,
            "k-zero-amt",
            D2,
        )
        .err()
        .ok_or("expected 422 on zero amount")?;
    assert_eq!(zero_err.status, 422);
    let usd_err = svc
        .cancel_and_replace(
            &mut budget,
            &req_id,
            repl_id.clone(),
            Money::new(2_100_000, CurrencyCode::USD)?,
            PAYEE_B,
            true,
            cfo.clone(),
            "cfo",
            7,
            "k-bad-cur",
            D2,
        )
        .err()
        .ok_or("expected 422 on currency mismatch")?;
    assert_eq!(usd_err.status, 422);
    let empty_acc_err = svc
        .cancel_and_replace(
            &mut budget,
            &req_id,
            repl_id.clone(),
            rub(2_100_000)?,
            "   ",
            true,
            cfo.clone(),
            "cfo",
            7,
            "k-blank-acc",
            D2,
        )
        .err()
        .ok_or("expected 422 on blank payee")?;
    assert_eq!(empty_acc_err.status, 422);
    assert_eq!(budget.balances().0, rub(11_000_000)?);

    // Valid cancel_and_replace after Z130 Signal releases 2M once and quarantines unverified payee.
    let repl = svc.cancel_and_replace(
        &mut budget,
        &req_id,
        repl_id.clone(),
        rub(2_100_000)?,
        PAYEE_B,
        false,
        cfo.clone(),
        "cfo",
        7,
        "k-cr-signal",
        D4,
    )?;
    assert_eq!(budget.balances().0, rub(9_000_000)?);
    assert_eq!(repl.outcome, EscalationOutcome::HeldBec);
    assert_eq!(repl.linked_previous_request_id, Some(req_id.clone()));

    // Unauthorized role cannot read a replayed outcome either (403 before replay check).
    let replay_denied = svc
        .cancel_and_replace(
            &mut budget,
            &req_id,
            repl_id,
            rub(2_100_000)?,
            PAYEE_B,
            false,
            cfo.clone(),
            "viewer",
            7,
            "k-cr-signal",
            D4,
        )
        .err()
        .ok_or("expected 403 on unauthorized replay")?;
    assert_eq!(replay_denied.status, 403);

    // Calling cancel_and_replace on already CancelledForReplacement with a NEW key fails 409.
    let pay3 = PaymentId::parse("pay_01J00000000000000000000003")?;
    let terminal_err = svc
        .cancel_and_replace(
            &mut budget,
            &req_id,
            pay3.clone(),
            rub(2_100_000)?,
            PAYEE_B,
            true,
            cfo.clone(),
            "cfo",
            7,
            "k-cr-terminal-new-key",
            D3,
        )
        .err()
        .ok_or("expected 409 on terminal cancel_and_replace")?;
    assert_eq!(terminal_err.status, 409);
    assert_eq!(
        terminal_err.code,
        "aifina.treasury.escalation_state_conflict"
    );

    // RejectedWithReason is also terminal for cancel_and_replace.
    let _ = svc.record_initial_stop(
        pay3.clone(),
        init,
        rub(1_000_000)?,
        PAYEE_A,
        HoldReason::BudgetLimitExceeded,
        1,
        rub(500_000)?,
        7,
        "k-stop-term",
        D1,
    )?;
    let _ = svc.reject_with_reason(&pay3, "k-rej-term", D2, cfo.clone(), "cfo", 7, "denied")?;
    let rej_terminal_err = svc
        .cancel_and_replace(
            &mut budget,
            &pay3,
            PaymentId::parse("pay_01J00000000000000000000004")?,
            rub(1_000_000)?,
            PAYEE_A,
            true,
            cfo,
            "cfo",
            7,
            "k-cr-after-rej",
            D3,
        )
        .err()
        .ok_or("expected 409 on rejected cancel_and_replace")?;
    assert_eq!(rej_terminal_err.status, 409);
    assert_eq!(budget.balances().0, rub(9_000_000)?);
    Ok(())
}
