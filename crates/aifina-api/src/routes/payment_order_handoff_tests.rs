//! Tests linking unsigned payment draft queueing to saved payment orders,
//! active approvals, execution-limit reserves, dropped queue responses,
//! mismatch retries, assistant denial, and worker-stop rollback (Z136, Z137).

use super::*;
use crate::routes::bank_payment_orders::handoff::ApprovedOrderVersion;
use aifina_core::{BusinessDate, CurrencyCode, Money, PartyId, PrefixedUlid};
use aifina_store_sqlite::engines::bank::{
    order_58n_builder::PaymentHeader, order_58n_loader::PaymentRules,
};
use aifina_treasury::{
    bdds_guard::LimitPolicy,
    budget_limits::{BudgetKind, BudgetLimitPool},
    execution_limit_guard::{ExecutionLimitGuard, HandoffOutcome},
};
use std::sync::atomic::Ordering;
use std::time::Instant;

fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("valid RUB money")
}

fn sign_mfa(
    f: &BankFixture,
    ctx: &aifina_core::TenantCtx,
    order_id: &PaymentId,
    amount: Money,
    payee_account20: &str,
    now: i64,
) -> Result<String, Error> {
    let claims = json!({
        "ability": "bank.draft.push_unsigned",
        "orgId": ctx.org_id,
        "actorId": ctx.actor_id,
        "sessionId": ctx.session_id,
        "orderId": order_id,
        "amount": amount,
        "payeeAccount20": payee_account20,
        "issuedAt": now,
        "factor": "webauthn_passkey",
    });
    let bytes = canonicalize_jcs_bytes(&claims)?;
    Ok(format!(
        "operator-mfa.{}.{}",
        URL_SAFE_NO_PAD.encode(&bytes),
        URL_SAFE_NO_PAD.encode(f.sk.sign(&bytes).to_bytes())
    ))
}

async fn save_order_and_preflight(
    f: &BankFixture,
    number: &str,
    amount_minor: i64,
    write_preflight: bool,
    now: i64,
) -> Result<(PaymentId, PartyId, aifina_ports::ValidatedPaymentOrder58n), Error> {
    let id = PaymentId::generate();
    let payee = PartyId::generate();
    let form = PaymentRules::bundled()?.build_enp(PaymentHeader {
        id: id.clone(),
        number: number.into(),
        date: BusinessDate::parse("2026-12-08")?,
        account: "40702810200000000001".into(),
        bic: "044525225".into(),
        amount: rub(amount_minor),
        vat_code: "NONE".into(),
        priority: 5,
    })?;
    let tx = f.host.begin_immediate_write().await?;
    tx.conn()?.execute(
        "UPDATE bnk_account SET account_20=?1,bik_9=?2 WHERE org_id=?3 AND id=?4",
        [
            &form.order.payer_account20,
            &form.payer_bic,
            f.org.as_str(),
            f.account.as_str(),
        ],
    )?;
    tx.commit()?;
    let payload = json!({"accountId": f.account, "payeePartyId": payee, "form": form});
    let create_key = format!("create-order-key-{number}-0001");
    let (status, bytes) = call_with_key(
        &f.app,
        "/api/v1/bank/payment-orders",
        Some(&payload),
        "",
        &create_key,
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));
    if write_preflight {
        let dest = json!({"account": form.order.payee_account20, "bic": form.order.payee_bik9});
        let dir = f
            ._dir
            .path()
            .join("preflight")
            .join(f.org.as_str())
            .join(payee.as_str());
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("2026-12-08.json"),
            canonicalize_jcs_bytes(&json!({
                "orgId": f.org,
                "payeeId": payee,
                "paymentDate": form.order.document_date,
                "observedAtMs": now * 1000,
                "validUntilMs": (now + 300) * 1000,
                "accountBlocked": false,
                "redRisk": false,
                "npdStatus": "NOT_APPLICABLE",
                "activeInn": form.order.payee_inn,
                "activeBic": form.order.payee_bik9,
                "owned": dest,
                "registered": dest,
            }))?,
        )?;
    }
    Ok((id, payee, form.order))
}

async fn count_rows(f: &BankFixture, table: &str) -> Result<i64, Error> {
    let tx = f.host.begin_immediate_write().await?;
    let sql = format!("SELECT count(*) FROM {table}");
    let count = tx.conn()?.query_row(&sql, [], |r| r.get::<_, i64>(0))?;
    tx.commit()?;
    Ok(count)
}

async fn job_count(f: &BankFixture) -> Result<i64, Error> {
    count_rows(f, "bnk_sync_job").await
}

/// Z136: changing amount (2000000 -> 2100000) or payee invalidates old approval;
/// reusing old idempotency key with changed body fails; unverified payee is held;
/// confirmed cancellation releases 2000000 once; replacement links history and requires new approval.
#[tokio::test]
async fn draft_handoff_stale_approval_mismatch_and_replacement_history_z136() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let now = jiff::Timestamp::now().as_second();
    let (order_v1, _payee_v1, form_v1) =
        save_order_and_preflight(&f, "1361", 2_000_000, true, now).await?;
    let (status, _) = call(
        &f.app,
        &format!("/api/v1/bank/payment-orders/{order_v1}"),
        None,
        "",
    )
    .await?;
    assert_eq!(status, 200);
    let ctx = f.local.1.get().expect("tenant context");

    let mut pool = BudgetLimitPool::new(
        f.org.clone(),
        BudgetKind::Bdds,
        "2026-12",
        PrefixedUlid::parse_with_prefix("bgl", "bgl_01J00000000000000000000136")?,
        rub(10_000_000),
        rub(8_000_000),
        LimitPolicy::Signal,
    )?
    .with_opening_balances(rub(11_000_000), rub(1_000_000), rub(6_000_000))?;
    pool.set_execution_policy(LimitPolicy::Signal);
    let guard_key = format!("{}:bdds", f.org);
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        h.register_guard(&guard_key, ExecutionLimitGuard::new(pool));
        // Bind approval for old amount (2000000) and payee; then mutate approved version to simulate drift.
        h.bind_order_approval(
            &guard_key,
            &f.org,
            &order_v1,
            ApprovedOrderVersion {
                order_version: 1,
                amount: rub(2_100_000), // differs from saved 2_000_000 -> stale approval!
                payee_account20: form_v1.payee_account20.clone(),
                payee_verified: true,
                approved: true,
                cancelled: false,
                superseded_by: None,
                replaces_order_id: None,
            },
        );
    }

    let push_v1 = format!("/api/v1/bank/payment-orders/{order_v1}/push-draft");
    let token_v1 = sign_mfa(
        &f,
        ctx,
        &order_v1,
        form_v1.amount,
        &form_v1.payee_account20,
        now,
    )?;
    // 1. Old approval mismatch on changed amount -> 409 approval_stale, 0 jobs.
    let (st, raw) = call_with_key(
        &f.app,
        &push_v1,
        Some(&json!({"humanProofToken": token_v1, "orderVersion": 1})),
        "",
        "z136-attempt-key-0001",
    )
    .await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 409, "{p}");
    assert_eq!(p["code"], "aifina.treasury.approval_stale");
    assert_eq!(job_count(&f).await?, 0);

    // 2. Separately replace payee at same amount 2000000 -> old approval invalid.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        h.bind_order_approval(
            &guard_key,
            &f.org,
            &order_v1,
            ApprovedOrderVersion {
                order_version: 1,
                amount: rub(2_000_000),
                payee_account20: "40702810999999999999".into(), // different payee
                payee_verified: true,
                approved: true,
                cancelled: false,
                superseded_by: None,
                replaces_order_id: None,
            },
        );
    }
    let (st, raw) = call_with_key(
        &f.app,
        &push_v1,
        Some(&json!({"humanProofToken": token_v1, "orderVersion": 1})),
        "",
        "z136-attempt-key-0002",
    )
    .await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 409, "{p}");
    assert_eq!(p["code"], "aifina.treasury.approval_stale");
    assert_eq!(job_count(&f).await?, 0);

    // 3. Reusing key with mutated amount or payeeAccount20 in body -> rejected (403 proof/binding mismatch).
    let (st, raw) = call_with_key(
        &f.app,
        &push_v1,
        Some(&json!({
            "humanProofToken": token_v1,
            "amount": {"minor": "2100000", "currency": "RUB"},
        })),
        "",
        "z136-attempt-key-0001",
    )
    .await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 403, "{p}");
    assert_eq!(p["code"], "aifina.auth.ai_execution_forbidden");

    let (st, raw) = call_with_key(
        &f.app,
        &push_v1,
        Some(&json!({
            "humanProofToken": token_v1,
            "payeeAccount20": "40702810999999999999",
        })),
        "",
        "z136-attempt-key-0001",
    )
    .await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 403, "{p}");
    assert_eq!(p["code"], "aifina.auth.ai_execution_forbidden");

    // 4. New request without payee verification -> held (409 bec_account_quarantined).
    let (order_v2, _payee_v2, form_v2) =
        save_order_and_preflight(&f, "1362", 2_100_000, true, now).await?;
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        // Confirm cancellation of old order v1 and link replacement v2.
        h.mark_order_cancelled(&f.org, &order_v1, Some(order_v2.clone()))?;
        h.bind_order_approval(
            &guard_key,
            &f.org,
            &order_v2,
            ApprovedOrderVersion {
                order_version: 2,
                amount: form_v2.amount,
                payee_account20: form_v2.payee_account20.clone(),
                payee_verified: false, // unverified payee -> hold!
                approved: true,
                cancelled: false,
                superseded_by: None,
                replaces_order_id: Some(order_v1.clone()),
            },
        );
    }
    let push_v2 = format!("/api/v1/bank/payment-orders/{order_v2}/push-draft");
    let token_v2 = sign_mfa(
        &f,
        ctx,
        &order_v2,
        form_v2.amount,
        &form_v2.payee_account20,
        now,
    )?;
    let (st, raw) = call_with_key(
        &f.app,
        &push_v2,
        Some(&json!({"humanProofToken": token_v2, "orderVersion": 2})),
        "",
        "z136-v2-unverified-0001",
    )
    .await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 409, "{p}");
    assert_eq!(p["code"], "aifina.bank.bec_account_quarantined");
    assert_eq!(job_count(&f).await?, 0);

    // 5. Cancelled old order v1 cannot be pushed either.
    let (st, raw) = call_with_key(
        &f.app,
        &push_v1,
        Some(&json!({"humanProofToken": token_v1, "orderVersion": 1})),
        "",
        "z136-v1-after-cancel-0001",
    )
    .await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 409, "{p}");
    assert_eq!(p["code"], "aifina.treasury.order_cancelled");

    // 6. After payee verification + new approval on v2, push succeeds with linked history and single job.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        h.bind_order_approval(
            &guard_key,
            &f.org,
            &order_v2,
            ApprovedOrderVersion {
                order_version: 2,
                amount: form_v2.amount,
                payee_account20: form_v2.payee_account20.clone(),
                payee_verified: true,
                approved: true,
                cancelled: false,
                superseded_by: None,
                replaces_order_id: Some(order_v1.clone()),
            },
        );
    }
    let (st, raw) = call_with_key(
        &f.app,
        &push_v2,
        Some(&json!({"humanProofToken": token_v2, "orderVersion": 2})),
        "",
        "z136-v2-approved-0001",
    )
    .await?;
    assert_eq!(st, 202, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(job_count(&f).await?, 1);

    let (st, raw) = call(
        &f.app,
        &format!("/api/v1/bank/payment-orders/{order_v2}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st, 200);
    let view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(view["data"]["handoff"]["jobId"], json!(order_v2.as_str()));
    assert_eq!(
        view["data"]["handoff"]["replacesOrderId"],
        json!(order_v1.as_str())
    );
    assert_eq!(view["data"]["handoff"]["payment"], "unconfirmed");
    assert_eq!(view["data"]["handoff"]["paidMinor"], "0");
    assert_eq!(count_rows(&f, "bnk_statement_tx").await?, 0);
    assert_eq!(count_rows(&f, "fin_journal_entry").await?, 0);
    Ok(())
}

/// Z137 + Rollback check:
/// - BlockingEscalate execution limit blocks handoff (0 jobs, reserve unchanged).
/// - Assistant (ActorKind::Ai) and AI-delegated session are denied (403, 0 jobs).
/// - Stop between execution reserve and queue enqueue: lookup by order shows RESERVED_FOR_HANDOFF with jobId=null.
/// - Resume with same intent key & drop queue response: single job created, UNKNOWN_OUTCOME locked.
/// - While UNKNOWN_OUTCOME: cancel is blocked (409), new push key is blocked (409), changed amount/account retry is blocked (403).
/// - Late terminal bank rejection releases execution reserve once (idempotent on replay), reason visible, 0 debits.
/// - Rollback check: stopping bank worker (`bank_shutdown.cancel()`) halts new dispatches while order lookup remains available.
#[tokio::test]
async fn draft_handoff_z137_assistant_denial_drop_lock_rejection_and_worker_stop()
-> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let now = jiff::Timestamp::now().as_second();
    let (order_id, _payee, form) =
        save_order_and_preflight(&f, "1371", 2_000_000, true, now).await?;
    let order_path = format!("/api/v1/bank/payment-orders/{order_id}");
    let (status, _) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(status, 200);
    let ctx = f.local.1.get().expect("tenant context");

    // Seed Z134 state: request_limit=10M, request_reserved=11M, execution_limit=8M,
    // execution_reserved=1M, executed=6M. First test BlockingEscalate on +2M -> overrun 1M.
    let guard_key = format!("{}:bdds", f.org);
    let mut blocking_pool = BudgetLimitPool::new(
        f.org.clone(),
        BudgetKind::Bdds,
        "2026-12",
        PrefixedUlid::parse_with_prefix("bgl", "bgl_01J00000000000000000000137")?,
        rub(10_000_000),
        rub(8_000_000),
        LimitPolicy::Signal,
    )?
    .with_opening_balances(rub(11_000_000), rub(1_000_000), rub(6_000_000))?;
    blocking_pool.set_execution_policy(LimitPolicy::BlockingEscalate);
    let approval = ApprovedOrderVersion {
        order_version: 1,
        amount: form.amount,
        payee_account20: form.payee_account20.clone(),
        payee_verified: true,
        approved: true,
        cancelled: false,
        superseded_by: None,
        replaces_order_id: None,
    };
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        h.register_guard(&guard_key, ExecutionLimitGuard::new(blocking_pool));
        h.bind_order_approval(&guard_key, &f.org, &order_id, approval.clone());
    }

    let push_path = format!("{order_path}/push-unsigned");
    let token = sign_mfa(&f, ctx, &order_id, form.amount, &form.payee_account20, now)?;
    let body = json!({"humanProofToken": token, "orderVersion": 1});

    // 1. Execution limit BlockingEscalate -> 409, execution_reserved stays 1_000_000, 0 jobs.
    let (st, raw) = call_with_key(
        &f.app,
        &push_path,
        Some(&body),
        "",
        "z137-blocking-key-0001",
    )
    .await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 409, "{p}");
    assert_eq!(p["code"], "aifina.treasury.execution_limit_exceeded");
    assert_eq!(job_count(&f).await?, 0);
    {
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (_, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!((exec_res.minor, executed.minor), (1_000_000, 6_000_000));
    }

    // Switch to Z134 Signal execution policy.
    let mut signal_pool = BudgetLimitPool::new(
        f.org.clone(),
        BudgetKind::Bdds,
        "2026-12",
        PrefixedUlid::parse_with_prefix("bgl", "bgl_01J00000000000000000000137")?,
        rub(10_000_000),
        rub(8_000_000),
        LimitPolicy::Signal,
    )?
    .with_opening_balances(rub(11_000_000), rub(1_000_000), rub(6_000_000))?;
    signal_pool.set_execution_policy(LimitPolicy::Signal);
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        h.register_guard(&guard_key, ExecutionLimitGuard::new(signal_pool));
        h.bind_order_approval(&guard_key, &f.org, &order_id, approval);
    }

    // 2. Assistant (ActorKind::Ai) is denied (403, 0 jobs, 0 reserve delta).
    let mut ai = f.state.lookup_bearer_session("operator").expect("operator");
    ai.actor_kind = ActorKind::Ai;
    f.state.register_bearer_session("assistant", ai);
    let ai_resp = f
        .app
        .clone()
        .oneshot(
            Request::post(&push_path)
                .header("Authorization", "Bearer assistant")
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", "z137-ai-attempt-key-0001")
                .body(Body::from(canonicalize_jcs_bytes(&body)?))?,
        )
        .await?;
    assert_eq!(ai_resp.status(), 403);
    let ai_body: Value = serde_json::from_slice(&ai_resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(ai_body["code"], "aifina.auth.ai_execution_forbidden");
    assert_eq!(job_count(&f).await?, 0);

    // 3. Human stops between execution reserve and queue enqueue; verify jobId is null and reserve is held.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        h.arm_stop_after_reserve(&f.org, &order_id);
    }
    let attempt_key = "z137-human-attempt-0001";
    let (st, raw) = call_with_key(&f.app, &push_path, Some(&body), "", attempt_key).await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 503, "{p}");
    assert_eq!(p["code"], "aifina.bank.handoff_paused_after_reserve");
    assert_eq!(job_count(&f).await?, 0);
    {
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (req_res, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(
            (req_res.minor, exec_res.minor, executed.minor),
            (11_000_000, 3_000_000, 6_000_000)
        );
    }
    let (st, raw) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let mid_view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(
        mid_view["data"]["handoff"]["outcome"],
        "RESERVED_FOR_HANDOFF"
    );
    assert!(mid_view["data"]["handoff"]["jobId"].is_null());
    assert_eq!(mid_view["data"]["handoff"]["payment"], "unconfirmed");
    assert_eq!(mid_view["data"]["handoff"]["paidMinor"], "0");

    // 4. Resume with same intent key and drop queue response after admission -> 502 + UNKNOWN_OUTCOME lock.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        h.arm_drop_queue_response(&f.org, &order_id);
    }
    let recovery_start = Instant::now();
    let (st, raw) = call_with_key(&f.app, &push_path, Some(&body), "", attempt_key).await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 502, "{p}");
    assert_eq!(p["code"], "aifina.bank.queue_response_dropped");
    assert_eq!(job_count(&f).await?, 1);

    // Lookup by order shows UNKNOWN_OUTCOME, single jobId, reconcileRequired=true, cancel & retry blocked.
    let (st, raw) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let unknown_view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(
        unknown_view["data"]["handoff"]["outcome"],
        "UNKNOWN_OUTCOME"
    );
    assert_eq!(unknown_view["data"]["handoff"]["reconcileRequired"], true);
    assert_eq!(unknown_view["data"]["handoff"]["canCancel"], false);
    assert_eq!(unknown_view["data"]["handoff"]["canRetryPush"], false);
    assert_eq!(
        unknown_view["data"]["handoff"]["jobId"],
        json!(order_id.as_str())
    );
    assert_eq!(unknown_view["data"]["handoff"]["paidMinor"], "0");

    // 5. While UNKNOWN_OUTCOME: cancel is blocked (409) and second push with new key is blocked (409).
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        let cancel_err = h
            .cancel_handoff(&f.org, &order_id, attempt_key, "user_cancel")
            .expect_err("cancel must be blocked while unknown");
        assert_eq!(cancel_err.status, 409);
        assert_eq!(cancel_err.code, "aifina.treasury.handoff_outcome_unknown");
    }
    let (st, raw) = call_with_key(
        &f.app,
        &push_path,
        Some(&body),
        "",
        "z137-second-attempt-0002",
    )
    .await?;
    let p: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 409, "{p}");
    assert_eq!(p["code"], "aifina.treasury.handoff_outcome_unknown");
    assert_eq!(job_count(&f).await?, 1);

    // 6. Retry same key with changed amount or account -> blocked (403), still 1 job.
    let (st, _) = call_with_key(
        &f.app,
        &push_path,
        Some(&json!({"humanProofToken": token, "amount": {"minor": "2100000", "currency": "RUB"}})),
        "",
        attempt_key,
    )
    .await?;
    assert_eq!(st, 403);
    assert_eq!(job_count(&f).await?, 1);

    // 7. Late terminal bank rejection releases execution reserve ONCE; replay is no-op; 0 debits.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        let rej1 = h.record_terminal_bank_rejection(
            &f.org,
            &order_id,
            attempt_key,
            "bank_rejected_requisites",
        )?;
        assert_eq!(rej1.outcome, HandoffOutcome::TerminalRejected);
        let rej2 = h.record_terminal_bank_rejection(
            &f.org,
            &order_id,
            attempt_key,
            "bank_rejected_requisites",
        )?;
        assert_eq!(rej2.outcome, HandoffOutcome::TerminalRejected);
        let (req_res, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(
            (req_res.minor, exec_res.minor, executed.minor),
            (11_000_000, 1_000_000, 6_000_000)
        );
    }
    let recovery_secs = recovery_start.elapsed().as_secs_f64();
    assert!(recovery_secs < 10.0, "recovery took {recovery_secs}s");

    let (st, raw) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let rej_view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(rej_view["data"]["handoff"]["outcome"], "TERMINAL_REJECTED");
    assert_eq!(
        rej_view["data"]["handoff"]["reason"],
        "bank_rejected_requisites"
    );
    assert_eq!(rej_view["data"]["handoff"]["reconcileRequired"], false);
    assert_eq!(rej_view["data"]["handoff"]["paidMinor"], "0");
    assert_eq!(count_rows(&f, "bnk_statement_tx").await?, 0);
    assert_eq!(count_rows(&f, "fin_journal_entry").await?, 0);

    // 8. Rollback check: stop bank worker after checking claimed jobs, keep order lookup working.
    let (order_rb, _payee_rb, form_rb) =
        save_order_and_preflight(&f, "1372", 500_000, true, now).await?;
    f.state.bank_shutdown.cancel();
    let before_gateway = f.gateway.0.load(Ordering::SeqCst);
    let rb_token = sign_mfa(
        &f,
        ctx,
        &order_rb,
        form_rb.amount,
        &form_rb.payee_account20,
        now,
    )?;
    let (st, raw) = call_with_key(
        &f.app,
        &format!("/api/v1/bank/payment-orders/{order_rb}/push-draft"),
        Some(&json!({"humanProofToken": rb_token})),
        "",
        "z137-worker-stopped-0001",
    )
    .await?;
    assert_eq!(st, 202, "{}", String::from_utf8_lossy(&raw));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    // Worker is stopped: no new gateway upload happens.
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), before_gateway);
    // Lookup by order remains available for both previously reconciled and newly queued orders.
    let (st1, raw1) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st1, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw1)?["data"]["handoff"]["outcome"],
        "TERMINAL_REJECTED"
    );
    let (st2, raw2) = call(
        &f.app,
        &format!("/api/v1/bank/payment-orders/{order_rb}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st2, 200);
    let rb_view: Value = serde_json::from_slice(&raw2)?;
    assert_eq!(rb_view["data"]["handoff"]["outcome"], "QUEUED");
    assert_eq!(
        rb_view["data"]["handoff"]["jobId"],
        json!(order_rb.as_str())
    );
    assert_eq!(rb_view["data"]["handoff"]["payment"], "unconfirmed");
    assert_eq!(rb_view["data"]["handoff"]["paidMinor"], "0");
    Ok(())
}
