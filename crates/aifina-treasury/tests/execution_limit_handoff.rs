//! B42a integration tests: execution-limit gate before bank handoff (Z134, Z135, Z137).
#![forbid(unsafe_code)]

use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use aifina_core::{ActorId, ActorKind, CurrencyCode, Money, OrgId, PaymentId, PrefixedUlid};
use aifina_treasury::{
    bdds_guard::LimitPolicy,
    budget_limits::{BudgetKind, BudgetLimitPool},
    execution_limit_guard::{ExecutionLimitGuard, HandoffOutcome, HandoffRequest},
};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const ORG: &str = "org_01J00000000000000000000001";
const LINE: &str = "bgl_01J00000000000000000000001";
const HUMAN_1: &str = "usr_01J00000000000000000000001";
const HUMAN_2: &str = "usr_01J00000000000000000000002";
const ASSISTANT: &str = "usr_01J00000000000000000000009";
const PAY_1: &str = "pay_01J00000000000000000000001";
const PAY_2: &str = "pay_01J00000000000000000000002";
const DIGEST_1: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const DIGEST_2: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
const NOW_MS: i64 = 1_767_225_600_000;

fn rub(minor: i64) -> Result<Money, Box<dyn std::error::Error + Send + Sync>> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn usd(minor: i64) -> Result<Money, Box<dyn std::error::Error + Send + Sync>> {
    Ok(Money::new(minor, CurrencyCode::USD)?)
}

fn z134_guard(
    exec_policy: LimitPolicy,
) -> Result<ExecutionLimitGuard, Box<dyn std::error::Error + Send + Sync>> {
    let mut pool = BudgetLimitPool::new(
        OrgId::parse(ORG)?,
        BudgetKind::Bdds,
        "2026-12",
        PrefixedUlid::parse_with_prefix("bgl", LINE)?,
        rub(10_000_000)?,
        rub(8_000_000)?,
        LimitPolicy::Signal,
    )?
    .with_opening_balances(rub(11_000_000)?, rub(1_000_000)?, rub(6_000_000)?)?;
    pool.set_execution_policy(exec_policy);
    Ok(ExecutionLimitGuard::new(pool))
}

fn req(
    key: &str,
    digest: &str,
    order: &str,
    actor: &str,
    kind: ActorKind,
    amount: Money,
    expires_at_ms: i64,
) -> Result<HandoffRequest, Box<dyn std::error::Error + Send + Sync>> {
    Ok(HandoffRequest {
        attempt_key: key.into(),
        intent_digest: digest.into(),
        order_id: PaymentId::parse(order)?,
        order_version: 1,
        actor_id: ActorId::parse(actor)?,
        actor_kind: kind,
        policy_epoch: 7,
        amount,
        expires_at_ms,
    })
}

#[test]
fn z134_execution_blocking_vs_signal_independent_of_request_reserve() -> TestResult {
    // Blocking execution branch: overrun 1000000, execution_reserved stays 1000000.
    let mut blocking = z134_guard(LimitPolicy::BlockingEscalate)?;
    let r_blk = req(
        "k-z134-blk",
        DIGEST_1,
        PAY_1,
        HUMAN_1,
        ActorKind::Human,
        rub(2_000_000)?,
        NOW_MS + 60_000,
    )?;
    let out_blk = blocking.authorize_handoff(r_blk.clone(), NOW_MS)?;
    assert_eq!(out_blk.outcome, HandoffOutcome::EscalatedBlocking);
    assert_eq!(out_blk.overrun, rub(1_000_000)?);
    assert_eq!(out_blk.reserved_delta, rub(0)?);
    assert_eq!(blocking.balances().0, rub(11_000_000)?);
    assert_eq!(blocking.balances().2, rub(1_000_000)?);
    assert_eq!(blocking.balances().3, rub(6_000_000)?);

    // Replay returns identical outcome without changing counters.
    let replay_blk = blocking.authorize_handoff(r_blk, NOW_MS)?;
    assert_eq!(replay_blk, out_blk);
    assert_eq!(blocking.balances().2, rub(1_000_000)?);

    // Signal execution branch: overrun 1000000, execution_reserved becomes 3000000.
    let mut signal = z134_guard(LimitPolicy::Signal)?;
    let r_sig = req(
        "k-z134-sig",
        DIGEST_1,
        PAY_1,
        HUMAN_1,
        ActorKind::Human,
        rub(2_000_000)?,
        NOW_MS + 60_000,
    )?;
    let out_sig = signal.authorize_handoff(r_sig.clone(), NOW_MS)?;
    assert_eq!(out_sig.outcome, HandoffOutcome::ReservedForHandoff);
    assert_eq!(out_sig.overrun, rub(1_000_000)?);
    assert_eq!(out_sig.reserved_delta, rub(2_000_000)?);
    assert_eq!(signal.balances().0, rub(11_000_000)?);
    assert_eq!(signal.balances().2, rub(3_000_000)?);
    assert_eq!(signal.balances().3, rub(6_000_000)?);

    // Replay does not double-reserve execution limit.
    let replay_sig = signal.authorize_handoff(r_sig, NOW_MS)?;
    assert_eq!(replay_sig, out_sig);
    assert_eq!(signal.balances().2, rub(3_000_000)?);
    Ok(())
}

#[test]
fn z135_concurrent_boundary_currency_mismatch_and_attempt_conflict() -> TestResult {
    // 1. Two independent approvals racing for 1000000 free execution budget.
    let guard = Arc::new(Mutex::new(z134_guard(LimitPolicy::BlockingEscalate)?));
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for (idx, (key, pay, actor, digest)) in [
        ("k-race-1", PAY_1, HUMAN_1, DIGEST_1),
        ("k-race-2", PAY_2, HUMAN_2, DIGEST_2),
    ]
    .into_iter()
    .enumerate()
    {
        let g = Arc::clone(&guard);
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || -> Result<HandoffOutcome, String> {
            let amount = Money::new(1_000_000, CurrencyCode::RUB).map_err(|e| e.to_string())?;
            let r = req(
                key,
                digest,
                pay,
                actor,
                ActorKind::Human,
                amount,
                NOW_MS + 60_000,
            )
            .map_err(|e| e.to_string())?;
            b.wait();
            let mut locked = g.lock().unwrap_or_else(|e| e.into_inner());
            let rec = locked
                .authorize_handoff(r, NOW_MS + idx as i64)
                .map_err(|e| e.code)?;
            Ok(rec.outcome)
        }));
    }
    let mut outcomes = Vec::new();
    for h in handles {
        let joined = h.join().map_err(|_| "thread panicked")??;
        outcomes.push(joined);
    }
    assert_eq!(
        outcomes
            .iter()
            .filter(|o| **o == HandoffOutcome::ReservedForHandoff)
            .count(),
        1
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|o| **o == HandoffOutcome::EscalatedBlocking)
            .count(),
        1
    );
    let snapshot = guard.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(snapshot.balances().2, rub(2_000_000)?);
    assert_eq!(snapshot.history().len(), 2);
    drop(snapshot);

    // 2. Currency mismatch fails before mutating counters.
    let mut cur_guard = z134_guard(LimitPolicy::Signal)?;
    let cur_err = cur_guard
        .authorize_handoff(
            req(
                "k-usd",
                DIGEST_1,
                PAY_1,
                HUMAN_1,
                ActorKind::Human,
                usd(1_000_000)?,
                NOW_MS + 60_000,
            )?,
            NOW_MS,
        )
        .err()
        .ok_or("expected currency mismatch")?;
    assert_eq!(cur_err.code, "aifina.treasury.budget_currency_mismatch");
    assert_eq!(cur_guard.balances().2, rub(1_000_000)?);
    assert!(cur_guard.history().is_empty());

    // 3. Reusing attempt key with a different intent digest returns 409 Conflict.
    let mut dup_guard = z134_guard(LimitPolicy::Signal)?;
    let _ = dup_guard.authorize_handoff(
        req(
            "k-dup",
            DIGEST_1,
            PAY_1,
            HUMAN_1,
            ActorKind::Human,
            rub(1_000_000)?,
            NOW_MS + 60_000,
        )?,
        NOW_MS,
    )?;
    let dup_err = dup_guard
        .authorize_handoff(
            req(
                "k-dup",
                DIGEST_2,
                PAY_1,
                HUMAN_1,
                ActorKind::Human,
                rub(1_000_000)?,
                NOW_MS + 60_000,
            )?,
            NOW_MS,
        )
        .err()
        .ok_or("expected idempotency conflict")?;
    assert_eq!(dup_err.status, 409);
    assert_eq!(dup_err.code, "aifina.idempotency.payload_mismatch");
    Ok(())
}

#[test]
fn z137_human_only_unknown_outcome_locks_reserve_until_confirmed_rejection() -> TestResult {
    let mut g = z134_guard(LimitPolicy::Signal)?;

    // 1. Assistant cannot hand off.
    let agent_err = g
        .authorize_handoff(
            req(
                "k-agent",
                DIGEST_1,
                PAY_1,
                ASSISTANT,
                ActorKind::Ai,
                rub(2_000_000)?,
                NOW_MS + 60_000,
            )?,
            NOW_MS,
        )
        .err()
        .ok_or("expected agent denial")?;
    assert_eq!(agent_err.status, 403);
    assert_eq!(agent_err.code, "aifina.auth.human_actor_required");
    assert_eq!(g.balances().2, rub(1_000_000)?);

    // 2. Expired permit before reservation fails closed with zero reserve.
    let exp_err = g
        .authorize_handoff(
            req(
                "k-exp",
                DIGEST_1,
                PAY_1,
                HUMAN_1,
                ActorKind::Human,
                rub(2_000_000)?,
                NOW_MS - 1,
            )?,
            NOW_MS,
        )
        .err()
        .ok_or("expected expired permit error")?;
    assert_eq!(exp_err.status, 409);
    assert_eq!(exp_err.code, "aifina.treasury.handoff_permit_expired");
    assert_eq!(g.balances().2, rub(1_000_000)?);

    // 3. Human reserves (execution_reserved -> 3000000) and response drops -> UnknownOutcome.
    let reserved = g.authorize_handoff(
        req(
            "k-z137",
            DIGEST_1,
            PAY_1,
            HUMAN_1,
            ActorKind::Human,
            rub(2_000_000)?,
            NOW_MS + 60_000,
        )?,
        NOW_MS,
    )?;
    assert_eq!(reserved.outcome, HandoffOutcome::ReservedForHandoff);
    assert_eq!(g.balances().2, rub(3_000_000)?);

    let unknown = g.mark_outcome_unknown("k-z137", "queue_response_dropped_permit_expired")?;
    assert_eq!(unknown.outcome, HandoffOutcome::UnknownOutcome);
    assert!(unknown.reconcile_required);
    assert_eq!(g.balances().2, rub(3_000_000)?);

    // 4. While UnknownOutcome: second reserve and cancellation are both blocked.
    let retry_err = g
        .authorize_handoff(
            req(
                "k-z137-retry",
                DIGEST_2,
                PAY_1,
                HUMAN_1,
                ActorKind::Human,
                rub(2_000_000)?,
                NOW_MS + 120_000,
            )?,
            NOW_MS + 70_000,
        )
        .err()
        .ok_or("expected unknown outcome block")?;
    assert_eq!(retry_err.status, 409);
    assert_eq!(retry_err.code, "aifina.treasury.handoff_outcome_unknown");

    let cancel_err = g
        .cancel_before_handoff("k-z137", "user_clicked_cancel")
        .err()
        .ok_or("expected cancel blocked during unknown outcome")?;
    assert_eq!(cancel_err.status, 409);
    assert_eq!(cancel_err.code, "aifina.treasury.handoff_outcome_unknown");
    assert_eq!(g.balances().2, rub(3_000_000)?);

    // 5. Late verified terminal rejection releases unused execution reserve exactly once.
    // Request reserve (11000000) and executed (6000000) stay untouched.
    let rej = g.release_after_confirmed_rejection("k-z137", "bank_rejected_final")?;
    assert_eq!(rej.outcome, HandoffOutcome::TerminalRejected);
    assert_eq!(rej.reason.as_deref(), Some("bank_rejected_final"));
    assert!(!rej.reconcile_required);
    assert_eq!(g.balances().0, rub(11_000_000)?);
    assert_eq!(g.balances().2, rub(1_000_000)?);
    assert_eq!(g.balances().3, rub(6_000_000)?);

    // Replaying terminal rejection must NOT release a second time.
    let rej2 = g.release_after_confirmed_rejection("k-z137", "bank_rejected_final")?;
    assert_eq!(rej2, rej);
    assert_eq!(g.balances().2, rub(1_000_000)?);
    Ok(())
}
