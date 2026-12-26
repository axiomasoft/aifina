//! Integration tests for bank draft status recovery, stale-response filtering,
//! manual reconciliation without retry, terminal rejection reserve release,
//! B31 confirmed debit settlement (Z137, Z138), and worker-stop rollback (B43b).

use super::*;
use crate::routes::bank_payment_orders::handoff::ApprovedOrderVersion;
use crate::routes::bank_payment_orders::status::{BankResponseKind, BankStatusPollResult};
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
    let (status, bytes) = call_with_key(
        &f.app,
        "/api/v1/bank/payment-orders",
        Some(&payload),
        "",
        &format!("status-create-order-{number}-0001"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));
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
    Ok((id, payee, form.order))
}

async fn count_rows(f: &BankFixture, table: &str) -> Result<i64, Error> {
    let tx = f.host.begin_immediate_write().await?;
    let sql = format!("SELECT count(*) FROM {table}");
    let count = tx.conn()?.query_row(&sql, [], |r| r.get::<_, i64>(0))?;
    tx.commit()?;
    Ok(count)
}

async fn call_as_bearer(
    app: &Router,
    bearer: &str,
    path: &str,
    body: Option<&Value>,
    idem: &str,
) -> Result<(u16, Vec<u8>), Error> {
    let mut req = if body.is_some() {
        Request::post(path)
    } else {
        Request::get(path)
    }
    .header("Authorization", format!("Bearer {bearer}"));
    if !idem.is_empty() {
        req = req.header("Idempotency-Key", idem);
    }
    let payload = if let Some(v) = body {
        req = req.header("Content-Type", "application/json");
        Body::from(canonicalize_jcs_bytes(v)?)
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(req.body(payload)?).await?;
    let code = resp.status().as_u16();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((code, bytes))
}

fn seed_z134_signal(
    f: &BankFixture,
    order_id: &PaymentId,
    form: &aifina_ports::ValidatedPaymentOrder58n,
) -> Result<String, Error> {
    let guard_key = format!("{}:bdds", f.org);
    let mut pool = BudgetLimitPool::new(
        f.org.clone(),
        BudgetKind::Bdds,
        "2026-12",
        PrefixedUlid::parse_with_prefix("bgl", "bgl_01J00000000000000000000138")?,
        rub(10_000_000),
        rub(8_000_000),
        LimitPolicy::Signal,
    )?
    .with_opening_balances(rub(11_000_000), rub(1_000_000), rub(6_000_000))?;
    pool.set_execution_policy(LimitPolicy::Signal);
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
    let mut h = f.state.draft_handoffs.lock().expect("lock");
    h.register_guard(&guard_key, ExecutionLimitGuard::new(pool));
    h.bind_order_approval(&guard_key, &f.org, order_id, approval);
    Ok(guard_key)
}

/// Z137: assistant denied (403); human hits dropped queue response (502);
/// status poll unavailable -> MANUAL_RECONCILE_REQUIRED without retry or reserve release;
/// stale/foreign bank responses ignored; late final rejection releases reserve once,
/// notifies owner, replay is a no-op, zero debits posted.
#[tokio::test]
async fn payment_order_status_z137_manual_reconcile_stale_filter_and_rejection() -> Result<(), Error>
{
    let t0 = Instant::now();
    let f = setup_schema(true, true).await?;
    let now = jiff::Timestamp::now().as_second();
    let (order_id, _payee, form) = save_order_and_preflight(&f, "1372", 2_000_000, now).await?;
    let order_path = format!("/api/v1/bank/payment-orders/{order_id}");
    let push_path = format!("{order_path}/push-unsigned");
    let (st, _) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let ctx = f.local.1.get().expect("tenant context");
    let guard_key = seed_z134_signal(&f, &order_id, &form)?;
    let token = sign_mfa(&f, ctx, &order_id, form.amount, &form.payee_account20, now)?;
    let body = json!({"humanProofToken": token, "orderVersion": 1});

    // 1. Assistant denied.
    let mut ai = f.state.lookup_bearer_session("operator").expect("operator");
    ai.actor_kind = ActorKind::Ai;
    f.state.register_bearer_session("assistant-z137", ai);
    let (st, raw) = call_as_bearer(
        &f.app,
        "assistant-z137",
        &push_path,
        Some(&body),
        "z137-ai-01",
    )
    .await?;
    assert_eq!(st, 403, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(count_rows(&f, "bnk_sync_job").await?, 0);

    // 2. Human pushes unsigned draft; response dropped after enqueue.
    f.state
        .draft_handoffs
        .lock()
        .expect("lock")
        .arm_drop_queue_response(&f.org, &order_id);
    let attempt_key = "z137-status-attempt-0001";
    let (st, raw) = call_with_key(&f.app, &push_path, Some(&body), "", attempt_key).await?;
    let err: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 502, "{err}");
    assert_eq!(err["code"], "aifina.bank.queue_response_dropped");
    assert_eq!(count_rows(&f, "bnk_sync_job").await?, 1);
    let uploads_before = f.gateway.0.load(Ordering::SeqCst);

    // 3. Cancel blocked while unknown.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        let cancel_err = h
            .cancel_handoff(&f.org, &order_id, attempt_key, "user_cancel")
            .unwrap_err();
        assert_eq!(cancel_err.status, 409);
        assert_eq!(cancel_err.code, "aifina.treasury.handoff_outcome_unknown");
    }

    // 4. Status source unavailable -> MANUAL_RECONCILE_REQUIRED; no retry, reserve stays 3M.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        let rec = h.apply_bank_status_poll(
            &f.org,
            &order_id,
            attempt_key,
            order_id.as_str(),
            1,
            BankStatusPollResult::Unavailable {
                reason: "bank_status_timeout".to_owned(),
            },
        )?;
        assert_eq!(rec.kind, BankResponseKind::ManualReconcileRequired);
        assert!(rec.manual_reconcile_required);
        assert!(rec.reconcile_required);
        assert!(!rec.reserve_released_once);
        assert!(!rec.reserve_owner_notified);
        let (_, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!((exec_res.minor, executed.minor), (3_000_000, 6_000_000));
    }
    assert_eq!(count_rows(&f, "bnk_sync_job").await?, 1);
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), uploads_before);

    // 5. Stale/foreign bank replies (wrong job_id, attempt_key, order_version) do NOT clear uncertainty.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        for (bad_job, bad_key, bad_ver) in [
            ("pay_01J00000000000000000000000", attempt_key, 1),
            (order_id.as_str(), "z137-other-attempt-9999", 1),
            (order_id.as_str(), attempt_key, 2),
        ] {
            let stale = h.apply_bank_status_poll(
                &f.org,
                &order_id,
                bad_key,
                bad_job,
                bad_ver,
                BankStatusPollResult::TerminalRejected {
                    event_id: format!("evt-stale-{bad_job}-{bad_key}-{bad_ver}"),
                    external_ref: Some("ext-stale".to_owned()),
                    reason: "stale_reject".to_owned(),
                    observed_at_ms: now * 1000,
                },
            )?;
            assert!(stale.ignored_stale_event);
            assert!(stale.reconcile_required);
            assert!(!stale.reserve_released_once);
            assert!(!stale.reserve_owner_notified);
            let (_, _, exec_res, _, _) = h.guard(&guard_key).expect("guard").balances();
            assert_eq!(exec_res.minor, 3_000_000);
        }
    }

    // 6. Late matching final rejection via real HTTP /reconcile-status releases reserve once (3M -> 1M) and notifies owner.
    let reconcile_path = format!("{order_path}/reconcile-status");
    let reject_http = json!({
        "jobId": order_id.as_str(),
        "attemptKey": attempt_key,
        "orderVersion": 1,
        "poll": {
            "status": "TERMINAL_REJECTED",
            "eventId": "evt-z137-final-reject-1",
            "externalRef": "ext-z137-1",
            "reason": "bank_rejected_requisites",
            "observedAtMs": now * 1000 + 500
        }
    });
    let (st, raw) = call_as_bearer(
        &f.app,
        "assistant-z137",
        &reconcile_path,
        Some(&reject_http),
        "z137-reconcile-ai-0001",
    )
    .await?;
    assert_eq!(st, 403, "{}", String::from_utf8_lossy(&raw));
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&reject_http),
        "",
        "z137-reconcile-http-0001",
    )
    .await?;
    let first_body: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 200, "{first_body}");
    assert_eq!(first_body["data"]["kind"], "TERMINAL_REJECTED");
    assert_eq!(first_body["data"]["reserveReleasedOnce"], true);
    assert_eq!(first_body["data"]["reserveOwnerNotified"], true);
    assert_eq!(first_body["data"]["reconcileRequired"], false);
    assert_eq!(first_body["data"]["externalRef"], "ext-z137-1");
    assert_eq!(first_body["data"]["payment"], "unconfirmed");
    assert_eq!(
        first_body["data"]["paid"],
        json!({"minor": "0", "currency": "RUB"})
    );
    {
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (_, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!((exec_res.minor, executed.minor), (1_000_000, 6_000_000));
    }

    let reject_evt = BankStatusPollResult::TerminalRejected {
        event_id: "evt-z137-final-reject-1".to_owned(),
        external_ref: Some("ext-z137-1".to_owned()),
        reason: "bank_rejected_requisites".to_owned(),
        observed_at_ms: now * 1000 + 500,
    };
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        // Duplicate replay of same final rejection is a no-op.
        let replay = h.apply_bank_status_poll(
            &f.org,
            &order_id,
            attempt_key,
            order_id.as_str(),
            1,
            reject_evt,
        )?;
        assert!(replay.replayed_event);
        assert!(!replay.reserve_released_once);
        let (_, _, exec_res2, _, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(exec_res2.minor, 1_000_000);

        // Old DraftAccepted after TerminalRejected is ignored.
        let regressed = h.apply_bank_status_poll(
            &f.org,
            &order_id,
            attempt_key,
            order_id.as_str(),
            1,
            BankStatusPollResult::DraftAccepted {
                event_id: "evt-z137-late-accept".to_owned(),
                external_ref: "ext-z137-old".to_owned(),
                observed_at_ms: now * 1000 + 100,
            },
        )?;
        assert!(regressed.ignored_stale_event);
        assert_eq!(regressed.kind, BankResponseKind::TerminalRejected);
    }

    let (st, raw) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(view["data"]["handoff"]["statusKind"], "TERMINAL_REJECTED");
    assert_eq!(view["data"]["handoff"]["externalRef"], "ext-z137-1");
    assert_eq!(view["data"]["handoff"]["reserveOwnerNotified"], true);
    assert_eq!(
        view["data"]["handoff"]["paid"],
        json!({"minor": "0", "currency": "RUB"})
    );
    assert_eq!(count_rows(&f, "bnk_statement_tx").await?, 0);
    assert_eq!(count_rows(&f, "fin_journal_entry").await?, 0);
    println!("Z137_RECOVERY_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Z138: Signal branch after confirmed draft acceptance; unconfirmed movement changes nothing;
/// settled debit 500000 reduces request_reserved (11M -> 10.5M) and execution_reserved (3M -> 2.5M),
/// increases executed (6M -> 6.5M), leaves Q open = 1500000; replay is idempotent.
#[tokio::test]
async fn payment_order_status_z138_confirmed_debit_and_unconfirmed_guard() -> Result<(), Error> {
    let t0 = Instant::now();
    let f = setup_schema(true, true).await?;
    let now = jiff::Timestamp::now().as_second();
    let (order_id, _payee, form) = save_order_and_preflight(&f, "1381", 2_000_000, now).await?;
    let order_path = format!("/api/v1/bank/payment-orders/{order_id}");
    let push_path = format!("{order_path}/push-unsigned");
    let (st, _) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let ctx = f.local.1.get().expect("tenant context");
    let guard_key = seed_z134_signal(&f, &order_id, &form)?;
    let token = sign_mfa(&f, ctx, &order_id, form.amount, &form.payee_account20, now)?;
    let body = json!({"humanProofToken": token, "orderVersion": 1});
    let attempt_key = "z138-signal-attempt-0001";

    let (st, raw) = call_with_key(&f.app, &push_path, Some(&body), "", attempt_key).await?;
    assert_eq!(st, 202, "{}", String::from_utf8_lossy(&raw));

    // Confirm DraftAccepted with externalRef; still unconfirmed payment and zero paid.
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        let accepted = h.apply_bank_status_poll(
            &f.org,
            &order_id,
            attempt_key,
            order_id.as_str(),
            1,
            BankStatusPollResult::DraftAccepted {
                event_id: "evt-z138-accepted-1".to_owned(),
                external_ref: "ext-z138-17".to_owned(),
                observed_at_ms: now * 1000,
            },
        )?;
        assert_eq!(accepted.kind, BankResponseKind::DraftAccepted);
        assert_eq!(accepted.external_ref.as_deref(), Some("ext-z138-17"));
        assert_eq!(accepted.payment, "unconfirmed");
        assert_eq!(accepted.paid.minor, 0);

        // Old NoResult after DraftAccepted is ignored.
        let old_no_res = h.apply_bank_status_poll(
            &f.org,
            &order_id,
            attempt_key,
            order_id.as_str(),
            1,
            BankStatusPollResult::NoResult {
                event_id: "evt-z138-old-no-result".to_owned(),
                observed_at_ms: now * 1000 - 10,
            },
        )?;
        assert!(old_no_res.ignored_stale_event);
        assert_eq!(old_no_res.kind, BankResponseKind::DraftAccepted);

        let (req_res, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(
            (req_res.minor, exec_res.minor, executed.minor),
            (11_000_000, 3_000_000, 6_000_000)
        );
    }

    // Unconfirmed movement (PendingHold) settles NOTHING.
    let pending_tx = PrefixedUlid::parse_with_prefix("btx", "btx_01J00000000000000000000138")?;
    let settled_tx = PrefixedUlid::parse_with_prefix("btx", "btx_01J00000000000000000000139")?;
    {
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        let err = h
            .settle_confirmed_debit(
                &f.org,
                &order_id,
                attempt_key,
                &pending_tx,
                BankStatementEntryStatus::PendingHold,
                rub(500_000),
            )
            .unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.treasury.debit_not_settled");
        let (req_res, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(
            (req_res.minor, exec_res.minor, executed.minor),
            (11_000_000, 3_000_000, 6_000_000)
        );

        // Confirmed B31 settled debit 500000 reduces both reserves once.
        let r1 = h.settle_confirmed_debit(
            &f.org,
            &order_id,
            attempt_key,
            &settled_tx,
            BankStatementEntryStatus::PostedSettled,
            rub(500_000),
        )?;
        assert!(!r1.replayed);
        assert_eq!(r1.outcome, HandoffOutcome::PartiallySettled);
        assert_eq!(r1.open_amount.minor, 1_500_000);
        assert_eq!(r1.request_reserved_after.minor, 10_500_000);
        assert_eq!(r1.execution_reserved_after.minor, 2_500_000);
        assert_eq!(r1.executed_after.minor, 6_500_000);

        // Exact replay of settled debit is idempotent.
        let r2 = h.settle_confirmed_debit(
            &f.org,
            &order_id,
            attempt_key,
            &settled_tx,
            BankStatementEntryStatus::PostedSettled,
            rub(500_000),
        )?;
        assert!(r2.replayed);
        assert_eq!(r2.open_amount.minor, 1_500_000);
        assert_eq!(r2.request_reserved_after.minor, 10_500_000);
        assert_eq!(r2.execution_reserved_after.minor, 2_500_000);
        assert_eq!(r2.executed_after.minor, 6_500_000);
    }

    let (st, raw) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(view["data"]["handoff"]["statusKind"], "DRAFT_ACCEPTED");
    assert_eq!(
        view["data"]["handoff"]["paid"],
        json!({"minor": "500000", "currency": "RUB"})
    );
    assert_eq!(view["data"]["handoff"]["payment"], "partially_settled");
    assert_eq!(
        view["data"]["budgetBalances"]["requestReserved"],
        json!({"minor": "10500000", "currency": "RUB"})
    );
    assert_eq!(
        view["data"]["budgetBalances"]["executionReserved"],
        json!({"minor": "2500000", "currency": "RUB"})
    );
    assert_eq!(
        view["data"]["budgetBalances"]["executed"],
        json!({"minor": "6500000", "currency": "RUB"})
    );
    assert_eq!(
        view["data"]["budgetBalances"]["openAmount"],
        json!({"minor": "1500000", "currency": "RUB"})
    );
    assert_eq!(
        view["data"]["budgetBalances"]["matchedDebits"],
        json!([{
            "statementRowId": settled_tx.as_str(),
            "amount": {"minor": "500000", "currency": "RUB"},
            "status": "POSTED_SETTLED",
            "confirmed": true
        }])
    );
    println!("Z138_RECOVERY_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Worker-stop rollback checks claimed jobs before stopping worker, keeps order lookup working
/// from a fresh session, rejects foreign organization (403), and enforces policy epoch revocation.
#[tokio::test]
async fn payment_order_status_worker_stop_foreign_org_and_fresh_session() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let now = jiff::Timestamp::now().as_second();
    let (order_id, _payee, form) = save_order_and_preflight(&f, "1379", 2_000_000, now).await?;
    let order_path = format!("/api/v1/bank/payment-orders/{order_id}");
    let push_path = format!("{order_path}/push-unsigned");
    let (st, _) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let ctx = f.local.1.get().expect("tenant context");
    seed_z134_signal(&f, &order_id, &form)?;
    let token = sign_mfa(&f, ctx, &order_id, form.amount, &form.payee_account20, now)?;
    let body = json!({"humanProofToken": token, "orderVersion": 1});
    let (st, raw) = call_with_key(&f.app, &push_path, Some(&body), "", "z137-rb-key-0001").await?;
    assert_eq!(st, 202, "{}", String::from_utf8_lossy(&raw));

    // Verify claimed/persisted job rows in SQLite BEFORE cancelling bank worker.
    let job_state: String = {
        let tx = f.host.begin_immediate_write().await?;
        let state = tx.conn()?.query_row(
            "SELECT state FROM bnk_sync_job WHERE org_id=?1 AND id=?2",
            [f.org.as_str(), order_id.as_str()],
            |r| r.get(0),
        )?;
        tx.commit()?;
        state
    };
    assert!(matches!(
        job_state.as_str(),
        "QUEUED" | "DISPATCHING" | "DONE"
    ));
    let uploads_at_stop = f.gateway.0.load(Ordering::SeqCst);
    f.state.bank_shutdown.cancel();

    // Fresh session (same org, active policy_epoch) can still read order & handoff after worker stop.
    let mut fresh = f.state.lookup_bearer_session("operator").expect("operator");
    fresh.session_id = SessionId::generate();
    f.state.register_bearer_session("operator-fresh", fresh);
    let (st, raw) = call_as_bearer(&f.app, "operator-fresh", &order_path, None, "").await?;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(view["data"]["handoff"]["jobId"], order_id.as_str());
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), uploads_at_stop);

    // Stale policy epoch (p7 != active) is rejected with 409 aifina.auth.policy_epoch_stale.
    let mut stale = f.state.lookup_bearer_session("operator").expect("operator");
    stale.session_id = SessionId::generate();
    stale.policy_epoch = stale.policy_epoch.saturating_add(1);
    f.state
        .register_bearer_session("operator-stale-epoch", stale);
    let (st, raw) = call_as_bearer(&f.app, "operator-stale-epoch", &order_path, None, "").await?;
    assert_eq!(st, 409, "{}", String::from_utf8_lossy(&raw));
    let stale_err: Value = serde_json::from_slice(&raw)?;
    assert_eq!(stale_err["code"], "aifina.auth.policy_epoch_stale");

    // Foreign organization cannot read the order or its handoff (403).
    let mut foreign = f.state.lookup_bearer_session("operator").expect("operator");
    foreign.org_id = OrgId::generate();
    foreign.session_id = SessionId::generate();
    f.state.register_bearer_session("foreign-org", foreign);
    let (st, _) = call_as_bearer(&f.app, "foreign-org", &order_path, None, "").await?;
    assert_eq!(st, 403);

    // Revoked session (missing / removed after p7 -> p8) is rejected (401).
    let (st, _) = call_as_bearer(&f.app, "revoked-p8", &order_path, None, "").await?;
    assert_eq!(st, 401);
    Ok(())
}
