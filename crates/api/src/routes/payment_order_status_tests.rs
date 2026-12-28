//! Integration tests for bank draft status recovery, stale-response filtering,
//! manual reconciliation without retry, terminal rejection reserve release,
//! real B31 confirmed debit settlement (Z137, Z138), restart hydration, and worker-stop rollback (B43b).

use super::*;
use crate::routes::bank_payment_orders::handoff::ApprovedOrderVersion;
use aifina_core::{BusinessDate, CurrencyCode, Money, PartyId, PrefixedUlid, ProblemDetails};
use std::collections::VecDeque;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;
use aifina_store_sqlite::engines::bank::{
    order_58n_builder::PaymentHeader, order_58n_loader::PaymentRules,
};
use aifina_treasury::{
    bdds_guard::LimitPolicy,
    budget_limits::{BudgetKind, BudgetLimitPool},
    execution_limit_guard::ExecutionLimitGuard,
};

fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("valid RUB money")
}

/// Egress stub wrapping `bank_smoke::Gateway`: delegates `draft.upload` normally while
/// serving queued `draft.status` responses from the simulated bank status endpoint.
struct StatusSourceGateway {
    inner: Arc<Gateway>,
    status_replies: Mutex<VecDeque<Result<EgressResponse, ProblemDetails>>>,
    status_calls: AtomicUsize,
}

impl StatusSourceGateway {
    fn new(inner: Arc<Gateway>) -> Self {
        Self {
            inner,
            status_replies: Mutex::new(VecDeque::new()),
            status_calls: AtomicUsize::new(0),
        }
    }

    fn push_json(&self, body: Value) -> Result<(), Error> {
        self.status_replies
            .lock()
            .expect("replies lock")
            .push_back(Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&body)?,
            }));
        Ok(())
    }

    fn push_http_status(&self, status_code: u16, body: &str) {
        self.status_replies
            .lock()
            .expect("replies lock")
            .push_back(Ok(EgressResponse {
                status_code,
                headers: Default::default(),
                body_bytes: body.as_bytes().to_vec(),
            }));
    }

    fn push_error(&self, code: &str, msg: &str) {
        self.status_replies
            .lock()
            .expect("replies lock")
            .push_back(Err(ProblemDetails::from_code(code, msg).with_status(503)));
    }
}

impl EgressPort for StatusSourceGateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let body: Value = serde_json::from_slice(r.body_bytes.as_deref().unwrap_or_default())
                .unwrap_or(Value::Null);
            if body["operation"].as_str() == Some("draft.status") {
                assert!(!r.enforce_draft_only_payload_guard);
                self.status_calls.fetch_add(1, Ordering::SeqCst);
                if let Some(reply) = self
                    .status_replies
                    .lock()
                    .expect("replies lock")
                    .pop_front()
                {
                    return reply;
                }
                return Err(ProblemDetails::from_code(
                    "aifina.bank.upstream",
                    "no staged status reply",
                )
                .with_status(503));
            }
            self.inner.send_signed_or_pinned_request(r).await
        })
    }
}

struct StatusFixture {
    f: BankFixture,
    egress: Arc<StatusSourceGateway>,
    seal: Arc<RwLock<LocalAuthorityAnchor>>,
}

async fn setup_status_fixture() -> Result<StatusFixture, Error> {
    let dir = tempfile::tempdir()?;
    let db_dir = dir.path().join("db");
    std::fs::create_dir(&db_dir)?;
    let host = Arc::new(SqliteLifecycleHost::open(
        db_dir.join("bank.db"),
        &Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?);
    let sk = SigningKey::from_bytes(&[9; 32]);
    let seal = Arc::new(RwLock::new(LocalAuthorityAnchor::initialize_new(
        dir.path().join("seal"),
        &db_dir,
        AuthoritySealPayload {
            origin_lineage_id: "local".into(),
            active_lineage_id: "local".into(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: Default::default(),
        },
        &sk,
    )?));
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let conn = PaymentId::generate();
    let account = PaymentId::generate();
    {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(
            "CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,writer_epoch INTEGER,active_lineage_id TEXT) STRICT;
             INSERT INTO _aifina_authority_state VALUES(1,1,'local');",
        )?;
        acquiring::install(db, &org, &tenant)?;
        tax::migrate(db)?;
        db.execute(
            "INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref,expires_at_ms) VALUES(?1,?2,'tochka','sec_01J00000000000000000000001',4000000000000)",
            [conn.as_str(), org.as_str()],
        )?;
        db.execute(
            "INSERT INTO bnk_account VALUES(?1,?2,?3,'12345678901234567890','123456789','RUB')",
            [account.as_str(), org.as_str(), conn.as_str()],
        )?;
        tx.commit()?;
    }
    let gateway = Arc::new(Gateway::default());
    let egress = Arc::new(StatusSourceGateway::new(gateway.clone()));
    let store = Arc::new(SqliteBankStore(host.clone(), seal.clone()));
    let local = Arc::new(Local(host.clone(), OnceLock::new()));
    let state = build_state_for_host(
        dir.path(),
        &org,
        &tenant,
        &sk,
        store.clone(),
        egress.clone(),
        local.clone(),
        None,
    )?;
    let role = PersonaId::BankTreasuryOperator;
    let session = BearerSession {
        org_id: org.clone(),
        tenant_id: tenant,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.as_str().into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    };
    state.authz.grant_role(
        UserRoleAssignment {
            id: "fixture".into(),
            org_id: org.clone(),
            user_id: session.actor_id.to_string(),
            role_id: role.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "bank status fixture".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session("operator", session);
    let state = Arc::new(state);
    let app = build_router(state.clone());
    Ok(StatusFixture {
        f: BankFixture {
            _dir: dir,
            app,
            host,
            local,
            store,
            sk,
            org,
            conn,
            account,
            state,
            gateway,
        },
        egress,
        seal,
    })
}

#[expect(clippy::too_many_arguments, reason = "test fixture builder")]
fn build_state_for_host(
    root_dir: &std::path::Path,
    _org: &OrgId,
    _tenant: &TenantId,
    sk: &SigningKey,
    store: Arc<SqliteBankStore>,
    egress: Arc<StatusSourceGateway>,
    local: Arc<Local>,
    operator: Option<BearerSession>,
) -> Result<ApiState, Error> {
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("tochka", sk.verifying_key());
    let mut issuers = aifina_licensing::TrustedKeyRing::empty();
    issuers.insert("operator-mfa", sk.verifying_key());
    state.bank = Some(Arc::new(BankRuntime {
        payment_mfa_keys: issuers,
        preflight_dir: root_dir.join("preflight"),
        keys,
        invalid_webhook_signatures: Default::default(),
        store,
        transport: Arc::new(Proxyma {
            egress,
            endpoint: "https://bank.test/proxyma".into(),
            pin: "00".repeat(32),
        }),
    }));
    state.command_bus = Arc::new(crate::authz_cqrs::AuthzCommandBus::new(
        local.clone(),
        state.authz.clone(),
        None,
        Arc::new(|| jiff::Timestamp::now().as_second()),
    ));
    state.semantic_query = local;
    if let Some(sess) = operator {
        state.authz.grant_role(
            UserRoleAssignment {
                id: "fixture-restart".into(),
                org_id: sess.org_id.clone(),
                user_id: sess.actor_id.to_string(),
                role_id: PersonaId::BankTreasuryOperator.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "restart hydration check".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.register_bearer_session("operator", sess);
    }
    Ok(state)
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

fn register_readonly_role(f: &BankFixture, token: &str) -> Result<(), Error> {
    let mut ro = f.state.lookup_bearer_session("operator").expect("operator");
    ro.actor_id = ActorId::generate();
    ro.session_id = SessionId::generate();
    ro.active_role_id = PersonaId::Cfo.as_str().into();
    f.state.authz.grant_role(
        UserRoleAssignment {
            id: format!("ro-{token}"),
            org_id: f.org.clone(),
            user_id: ro.actor_id.to_string(),
            role_id: PersonaId::Cfo.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "readonly reconcile-status 403 test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    f.state.register_bearer_session(token, ro);
    Ok(())
}

/// Z137: assistant denied (403); read-only role denied (403); client-spoofed poll rejected (422);
/// human hits dropped queue response (502); ALL status polls run via real HTTP /reconcile-status
/// querying the connected bank source (`draft.status`): unavailable -> MANUAL_RECONCILE_REQUIRED
/// without retry or reserve release; stale/foreign responses ignored; late final rejection
/// releases reserve once and notifies owner; duplicate replay and regressed DraftAccepted ignored.
#[tokio::test]
async fn payment_order_status_z137_manual_reconcile_stale_filter_and_rejection() -> Result<(), Error>
{
    let t0 = Instant::now();
    let sf = setup_status_fixture().await?;
    let f = &sf.f;
    let now = jiff::Timestamp::now().as_second();
    let (order_id, _payee, form) = save_order_and_preflight(f, "1372", 2_000_000, now).await?;
    let order_path = format!("/api/v1/bank/payment-orders/{order_id}");
    let push_path = format!("{order_path}/push-unsigned");
    let reconcile_path = format!("{order_path}/reconcile-status");
    let (st, _) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let ctx = f.local.1.get().expect("tenant context");
    let guard_key = seed_z134_signal(f, &order_id, &form)?;
    let token = sign_mfa(f, ctx, &order_id, form.amount, &form.payee_account20, now)?;
    let body = json!({"humanProofToken": token, "orderVersion": 1});

    // 1. Assistant denied on push-unsigned.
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
    assert_eq!(count_rows(f, "bnk_sync_job").await?, 0);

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
    assert_eq!(count_rows(f, "bnk_sync_job").await?, 1);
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

    // 3b. Read-only role (bank.statement.read without bank.statement.import_match) denied (403).
    register_readonly_role(f, "readonly-cfo-z137")?;
    let (st, raw) = call_as_bearer(
        &f.app,
        "readonly-cfo-z137",
        &reconcile_path,
        Some(&json!({})),
        "z137-ro-0001",
    )
    .await?;
    assert_eq!(st, 403, "{}", String::from_utf8_lossy(&raw));

    // 3c. Assistant denied on reconcile-status (403).
    let (st, raw) = call_as_bearer(
        &f.app,
        "assistant-z137",
        &reconcile_path,
        Some(&json!({})),
        "z137-reconcile-ai-0001",
    )
    .await?;
    assert_eq!(st, 403, "{}", String::from_utf8_lossy(&raw));

    // 3d. Client-supplied forged `poll` payload is rejected (422) without touching the bank source.
    let forged = json!({
        "poll": {
            "status": "TERMINAL_REJECTED",
            "eventId": "evt-forged-1",
            "reason": "forged",
            "observedAtMs": now * 1000
        }
    });
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&forged),
        "",
        "z137-forged-poll-0001",
    )
    .await?;
    assert_eq!(st, 422, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(sf.egress.status_calls.load(Ordering::SeqCst), 0);

    // 4. Bank status source unavailable -> real HTTP /reconcile-status returns MANUAL_RECONCILE_REQUIRED;
    //    no retry (uploads unchanged), reserve stays 3M.
    sf.egress
        .push_error("aifina.bank.timeout", "bank_status_timeout");
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&json!({})),
        "",
        "z137-reconcile-unavail-1",
    )
    .await?;
    let unavail: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 200, "{unavail}");
    assert_eq!(unavail["data"]["kind"], "MANUAL_RECONCILE_REQUIRED");
    assert_eq!(unavail["data"]["manualReconcileRequired"], true);
    assert_eq!(unavail["data"]["reconcileRequired"], true);
    assert_eq!(unavail["data"]["reserveReleasedOnce"], false);
    assert_eq!(unavail["data"]["reserveOwnerNotified"], false);
    {
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (_, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!((exec_res.minor, executed.minor), (3_000_000, 6_000_000));
    }
    assert_eq!(count_rows(f, "bnk_sync_job").await?, 1);
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), uploads_before);

    // 4b. HTTP 503 from bank status source also preserves MANUAL_RECONCILE_REQUIRED without retry.
    sf.egress.push_http_status(503, "unavailable");
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&json!({})),
        "",
        "z137-reconcile-http503-1",
    )
    .await?;
    let unavail2: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 200, "{unavail2}");
    assert_eq!(unavail2["data"]["kind"], "MANUAL_RECONCILE_REQUIRED");
    assert_eq!(unavail2["data"]["reserveReleasedOnce"], false);
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), uploads_before);

    // 5. Stale/foreign bank replies (wrong job_id, attempt_key, order_version) via real HTTP /reconcile-status
    //    do NOT clear uncertainty or release reserve.
    for (idx, (bad_job, bad_key, bad_ver)) in [
        ("pay_01J00000000000000000000000", attempt_key, 1),
        (order_id.as_str(), "z137-other-attempt-9999", 1),
        (order_id.as_str(), attempt_key, 2),
    ]
    .into_iter()
    .enumerate()
    {
        sf.egress.push_json(json!({
            "jobId": bad_job,
            "attemptKey": bad_key,
            "orderVersion": bad_ver,
            "poll": {
                "status": "TERMINAL_REJECTED",
                "eventId": format!("evt-stale-{idx}"),
                "externalRef": "ext-stale",
                "reason": "stale_reject",
                "observedAtMs": now * 1000
            }
        }))?;
        let (st, raw) = call_with_key(
            &f.app,
            &reconcile_path,
            Some(&json!({})),
            "",
            &format!("z137-reconcile-stale-{idx}"),
        )
        .await?;
        let stale: Value = serde_json::from_slice(&raw)?;
        assert_eq!(st, 200, "{stale}");
        assert_eq!(stale["data"]["ignoredStaleEvent"], true);
        assert_eq!(stale["data"]["reconcileRequired"], true);
        assert_eq!(stale["data"]["reserveReleasedOnce"], false);
        assert_eq!(stale["data"]["reserveOwnerNotified"], false);
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (_, _, exec_res, _, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(exec_res.minor, 3_000_000);
    }

    // 6. Late matching final rejection from the bank source via real HTTP /reconcile-status
    //    releases reserve once (3M -> 1M) and notifies owner.
    let final_reject_reply = json!({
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
    sf.egress.push_json(final_reject_reply.clone())?;
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&json!({})),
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

    // 7. Duplicate replay of final rejection via HTTP /reconcile-status is a no-op.
    sf.egress.push_json(final_reject_reply)?;
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&json!({})),
        "",
        "z137-reconcile-replay-01",
    )
    .await?;
    let replay: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 200, "{replay}");
    assert_eq!(replay["data"]["replayedEvent"], true);
    assert_eq!(replay["data"]["reserveReleasedOnce"], false);
    {
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (_, _, exec_res, _, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(exec_res.minor, 1_000_000);
    }

    // 8. Old DraftAccepted after TerminalRejected via HTTP /reconcile-status is ignored.
    sf.egress.push_json(json!({
        "jobId": order_id.as_str(),
        "attemptKey": attempt_key,
        "orderVersion": 1,
        "poll": {
            "status": "DRAFT_ACCEPTED",
            "eventId": "evt-z137-late-accept",
            "externalRef": "ext-z137-old",
            "observedAtMs": now * 1000 + 100
        }
    }))?;
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&json!({})),
        "",
        "z137-reconcile-regress-1",
    )
    .await?;
    let regressed: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 200, "{regressed}");
    assert_eq!(regressed["data"]["ignoredStaleEvent"], true);
    assert_eq!(regressed["data"]["kind"], "TERMINAL_REJECTED");

    assert_eq!(f.gateway.0.load(Ordering::SeqCst), uploads_before);
    assert_eq!(sf.egress.status_calls.load(Ordering::SeqCst), 8);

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
    assert_eq!(count_rows(f, "bnk_statement_tx").await?, 0);
    assert_eq!(count_rows(f, "fin_journal_entry").await?, 0);
    println!("Z137_RECOVERY_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Z138: Signal branch after confirmed draft acceptance via real HTTP /reconcile-status;
/// real B31 settlement route (`POST /api/v1/metadata/commands/treasury.payment_request.settle`)
/// rejects unconfirmed `PENDING_HOLD` movement (422, zero balance changes);
/// settles confirmed `POSTED_SETTLED` debit 500000 from real `bnk_statement_tx`, reduces
/// request_reserved (11M -> 10.5M) and execution_reserved (3M -> 2.5M), increases executed (6M -> 6.5M),
/// leaves Q open = 1500000; replay is idempotent; fresh restarted ApiState hydrates the settled state.
#[tokio::test]
async fn payment_order_status_z138_confirmed_debit_and_unconfirmed_guard() -> Result<(), Error> {
    let t0 = Instant::now();
    let sf = setup_status_fixture().await?;
    let f = &sf.f;
    let now = jiff::Timestamp::now().as_second();
    let (order_id, payee_id, form) = save_order_and_preflight(f, "1381", 2_000_000, now).await?;
    let order_path = format!("/api/v1/bank/payment-orders/{order_id}");
    let push_path = format!("{order_path}/push-unsigned");
    let reconcile_path = format!("{order_path}/reconcile-status");
    let (st, _) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let ctx = f.local.1.get().expect("tenant context");
    let guard_key = seed_z134_signal(f, &order_id, &form)?;
    let token = sign_mfa(f, ctx, &order_id, form.amount, &form.payee_account20, now)?;
    let body = json!({"humanProofToken": token, "orderVersion": 1});
    let attempt_key = "z138-signal-attempt-0001";

    let (st, raw) = call_with_key(&f.app, &push_path, Some(&body), "", attempt_key).await?;
    assert_eq!(st, 202, "{}", String::from_utf8_lossy(&raw));

    // Wait for the real bank worker to finish uploading the unsigned draft (`external-17`).
    wait_for(
        &f.host,
        "SELECT count(*) FROM bnk_payment_order_58n WHERE state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK' AND external_draft_id='external-17'",
    )
    .await?;

    // Confirm DraftAccepted via real HTTP /reconcile-status; payment remains unconfirmed, paid = 0.
    let accepted_reply = json!({
        "jobId": order_id.as_str(),
        "attemptKey": attempt_key,
        "orderVersion": 1,
        "poll": {
            "status": "DRAFT_ACCEPTED",
            "eventId": "evt-z138-accepted-1",
            "externalRef": "ext-z138-17",
            "observedAtMs": now * 1000
        }
    });
    sf.egress.push_json(accepted_reply.clone())?;
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&json!({})),
        "",
        "z138-reconcile-accept-1",
    )
    .await?;
    let accepted: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 200, "{accepted}");
    assert_eq!(accepted["data"]["kind"], "DRAFT_ACCEPTED");
    assert_eq!(accepted["data"]["externalRef"], "ext-z138-17");
    assert_eq!(accepted["data"]["payment"], "unconfirmed");
    assert_eq!(
        accepted["data"]["paid"],
        json!({"minor": "0", "currency": "RUB"})
    );

    // Old NoResult after DraftAccepted via real HTTP /reconcile-status is ignored.
    sf.egress.push_json(json!({
        "jobId": order_id.as_str(),
        "attemptKey": attempt_key,
        "orderVersion": 1,
        "poll": {
            "status": "NO_RESULT",
            "eventId": "evt-z138-old-no-result",
            "observedAtMs": now * 1000 - 10
        }
    }))?;
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&json!({})),
        "",
        "z138-reconcile-old-nores",
    )
    .await?;
    let old_no_res: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 200, "{old_no_res}");
    assert_eq!(old_no_res["data"]["ignoredStaleEvent"], true);
    assert_eq!(old_no_res["data"]["kind"], "DRAFT_ACCEPTED");

    // Seed real B31 treasury rows + real bnk_statement_tx movements (PENDING_HOLD and POSTED_SETTLED 500000).
    let pending_tx = PrefixedUlid::parse_with_prefix("btx", "btx_01J00000000000000000000138")?;
    let settled_tx = PrefixedUlid::parse_with_prefix("btx", "btx_01J00000000000000000000139")?;
    let imp_id = PrefixedUlid::parse_with_prefix("imp", "imp_01J00000000000000000000138")?;
    let lim_id = PrefixedUlid::parse_with_prefix("lim", "lim_01J00000000000000000000138")?;
    let dir_id = PrefixedUlid::parse_with_prefix("dir", "dir_01J00000000000000000000138")?;
    let art_id = PrefixedUlid::parse_with_prefix("art", "art_01J00000000000000000000138")?;
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute(
            "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'COMPANY','FNS','fns','{}',1,0,'/')",
            [f.org.as_str(), payee_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',1,'/')",
            [f.org.as_str(), dir_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Tax','tax',1,'/',0,'CF_OP','DEDUCTIBLE_100')",
            [f.org.as_str(), art_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',10000000,11000000,6000000,'SIGNAL')",
            [f.org.as_str(), lim_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2026-12')",
            [f.org.as_str(), lim_id.as_str(), dir_id.as_str(), art_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state) VALUES(?1,?2,?3,?4,?5,?6,?7,'RUB','2026-12-08',5,0,2000000,0,'APPROVED_IN_CALENDAR')",
            [
                f.org.as_str(),
                order_id.as_str(),
                lim_id.as_str(),
                f.account.as_str(),
                payee_id.as_str(),
                ctx.actor_id.as_str(),
                form.payee_account20.as_str(),
            ],
        )?;
        db.execute(
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,'2026-12-08','2026-12-08')",
            [f.org.as_str(), imp_id.as_str(), f.account.as_str(), &"a".repeat(64)],
        )?;
        db.execute(
            "INSERT INTO bnk_statement_tx(id,org_id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose) VALUES(?1,?2,?3,?4,'2026-12-08',500000,'RUB',0,'external-17',1,?5,0,'slot-pending','PENDING_HOLD','FNS',?6,'ENP hold')",
            [
                pending_tx.as_str(),
                f.org.as_str(),
                f.account.as_str(),
                imp_id.as_str(),
                &"b".repeat(64),
                form.payee_inn.as_str(),
            ],
        )?;
        db.execute(
            "INSERT INTO bnk_statement_tx(id,org_id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose) VALUES(?1,?2,?3,?4,'2026-12-08',500000,'RUB',0,'external-17',0,?5,1,'slot-settled','POSTED_SETTLED','FNS',?6,'ENP settled')",
            [
                settled_tx.as_str(),
                f.org.as_str(),
                f.account.as_str(),
                imp_id.as_str(),
                &"c".repeat(64),
                form.payee_inn.as_str(),
            ],
        )?;
        tx.commit()?;
    }

    let settle_path = "/api/v1/metadata/commands/treasury.payment_request.settle";

    // Unconfirmed PENDING_HOLD movement rejected by real B31 handler (422); zero balance changes.
    let (st, raw) = call_with_key(
        &f.app,
        settle_path,
        Some(&json!({"operation": "settle", "id": order_id.as_str(), "statementId": pending_tx.as_str()})),
        "",
        "z138-b31-pending-0001",
    )
    .await?;
    let pending_err: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 422, "{pending_err}");
    assert!(
        pending_err["detail"]
            .as_str()
            .is_some_and(|d| d.contains("settled debit")),
        "unexpected pending error: {pending_err}"
    );
    {
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (req_res, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(
            (req_res.minor, exec_res.minor, executed.minor),
            (11_000_000, 3_000_000, 6_000_000)
        );
    }

    // Confirmed POSTED_SETTLED debit 500000 settles via real B31 handler + persists handoff state.
    let (st, raw) = call_with_key(
        &f.app,
        settle_path,
        Some(&json!({"operation": "settle", "id": order_id.as_str(), "statementId": settled_tx.as_str()})),
        "",
        "z138-b31-settled-0001",
    )
    .await?;
    let settled_resp: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 201, "{settled_resp}");
    assert_eq!(
        settled_resp["data"]["paid"],
        json!({"minor": "500000", "currency": "RUB"})
    );
    assert_eq!(settled_resp["data"]["status"], "PARTIALLY_PAID");
    {
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (req_res, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(
            (req_res.minor, exec_res.minor, executed.minor),
            (10_500_000, 2_500_000, 6_500_000)
        );
    }

    // Replay with a new Idempotency-Key for the same settled statementId is idempotent (no double settle).
    let (st, raw) = call_with_key(
        &f.app,
        settle_path,
        Some(&json!({"operation": "settle", "id": order_id.as_str(), "statementId": settled_tx.as_str()})),
        "",
        "z138-b31-settled-0002",
    )
    .await?;
    assert_eq!(st, 201, "{}", String::from_utf8_lossy(&raw));
    {
        let h = f.state.draft_handoffs.lock().expect("lock");
        let (req_res, _, exec_res, executed, _) = h.guard(&guard_key).expect("guard").balances();
        assert_eq!(
            (req_res.minor, exec_res.minor, executed.minor),
            (10_500_000, 2_500_000, 6_500_000)
        );
    }

    // Post-settlement HTTP /reconcile-status returns live payment/paid instead of hardcoded zeros.
    sf.egress.push_json(accepted_reply)?;
    let (st, raw) = call_with_key(
        &f.app,
        &reconcile_path,
        Some(&json!({})),
        "",
        "z138-reconcile-after-01",
    )
    .await?;
    let after_poll: Value = serde_json::from_slice(&raw)?;
    assert_eq!(st, 200, "{after_poll}");
    assert_eq!(after_poll["data"]["replayedEvent"], true);
    assert_eq!(after_poll["data"]["payment"], "partially_settled");
    assert_eq!(
        after_poll["data"]["paid"],
        json!({"minor": "500000", "currency": "RUB"})
    );

    // Simulate full process restart: brand-new ApiState with empty in-memory draft_handoffs
    // reading the same durable file-backed SQLite database.
    let operator = f.state.lookup_bearer_session("operator").expect("operator");
    let restarted_state = Arc::new(build_state_for_host(
        f._dir.path(),
        &f.org,
        &operator.tenant_id.clone(),
        &f.sk,
        Arc::new(SqliteBankStore(f.host.clone(), sf.seal.clone())),
        sf.egress.clone(),
        Arc::new(Local(f.host.clone(), OnceLock::new())),
        Some(operator),
    )?);
    let restarted_app = build_router(restarted_state.clone());
    let (st, raw) = call(&restarted_app, &order_path, None, "").await?;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(view["data"]["handoff"]["statusKind"], "DRAFT_ACCEPTED");
    assert_eq!(view["data"]["handoff"]["outcome"], "PARTIALLY_SETTLED");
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
    let (req_res, _, exec_res, executed, _) = restarted_state
        .draft_handoff_guard_balances(&guard_key)
        .expect("hydrated guard");
    assert_eq!(
        (req_res.minor, exec_res.minor, executed.minor),
        (10_500_000, 2_500_000, 6_500_000)
    );
    println!("Z138_RECOVERY_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Worker-stop rollback checks claimed jobs before stopping worker, keeps order lookup working
/// from a fresh session, rejects foreign organization (403), and enforces policy epoch revocation.
#[tokio::test]
async fn payment_order_status_worker_stop_foreign_org_and_fresh_session() -> Result<(), Error> {
    let sf = setup_status_fixture().await?;
    let f = &sf.f;
    let now = jiff::Timestamp::now().as_second();
    let (order_id, _payee, form) = save_order_and_preflight(f, "1379", 2_000_000, now).await?;
    let order_path = format!("/api/v1/bank/payment-orders/{order_id}");
    let push_path = format!("{order_path}/push-unsigned");
    let (st, _) = call(&f.app, &order_path, None, "").await?;
    assert_eq!(st, 200);
    let ctx = f.local.1.get().expect("tenant context");
    seed_z134_signal(f, &order_id, &form)?;
    let token = sign_mfa(f, ctx, &order_id, form.amount, &form.payee_account20, now)?;
    let body = json!({"humanProofToken": token, "orderVersion": 1});
    let (st, raw) = call_with_key(&f.app, &push_path, Some(&body), "", "z137-rb-key-0001").await?;
    assert_eq!(st, 202, "{}", String::from_utf8_lossy(&raw));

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

    let mut fresh = f.state.lookup_bearer_session("operator").expect("operator");
    fresh.session_id = SessionId::generate();
    f.state.register_bearer_session("operator-fresh", fresh);
    let (st, raw) = call_as_bearer(&f.app, "operator-fresh", &order_path, None, "").await?;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let view: Value = serde_json::from_slice(&raw)?;
    assert_eq!(view["data"]["handoff"]["jobId"], order_id.as_str());
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), uploads_at_stop);

    let mut stale = f.state.lookup_bearer_session("operator").expect("operator");
    stale.session_id = SessionId::generate();
    stale.policy_epoch = stale.policy_epoch.saturating_add(1);
    f.state
        .register_bearer_session("operator-stale-epoch", stale);
    let (st, raw) = call_as_bearer(&f.app, "operator-stale-epoch", &order_path, None, "").await?;
    assert_eq!(st, 409, "{}", String::from_utf8_lossy(&raw));
    let stale_err: Value = serde_json::from_slice(&raw)?;
    assert_eq!(stale_err["code"], "aifina.auth.policy_epoch_stale");

    let mut foreign = f.state.lookup_bearer_session("operator").expect("operator");
    foreign.org_id = OrgId::generate();
    foreign.session_id = SessionId::generate();
    f.state.register_bearer_session("foreign-org", foreign);
    let (st, _) = call_as_bearer(&f.app, "foreign-org", &order_path, None, "").await?;
    assert_eq!(st, 403);

    let (st, _) = call_as_bearer(&f.app, "revoked-p8", &order_path, None, "").await?;
    assert_eq!(st, 401);
    Ok(())
}
