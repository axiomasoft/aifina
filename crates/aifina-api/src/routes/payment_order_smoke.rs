use super::*;
use aifina_core::{BusinessDate, CurrencyCode, Money, PartyId};
use aifina_store_sqlite::engines::bank::{
    order_58n_builder::PaymentHeader, order_58n_loader::PaymentRules,
};
use std::sync::atomic::Ordering;

#[tokio::test]
async fn payment_order_smoke_proof_gated_upload_and_replay() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let id = PaymentId::generate();
    let payee = PartyId::generate();
    let form = PaymentRules::bundled()?.build_enp(PaymentHeader {
        id: id.clone(),
        number: "42".into(),
        date: BusinessDate::parse("2026-12-08")?,
        account: "40702810200000000001".into(),
        bic: "044525225".into(),
        amount: Money::new(1_250_050, CurrencyCode::RUB)?,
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
    let payload = json!({"accountId":f.account,"payeePartyId":payee,"form":form});
    let (status, bytes) = call(&f.app, "/api/v1/bank/payment-orders", Some(&payload), "").await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));
    let path = format!("/api/v1/bank/payment-orders/{id}");
    let (status, bytes) = call(&f.app, &path, None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let data = &serde_json::from_slice::<Value>(&bytes)?["data"];
    assert_eq!(
        data["form"],
        json!({
            "101":"01","102":"0","103":"770701001","104":"18201061201010000510",
            "105":"0","106":"0","107":"0","108":"0","109":"0","15":"40102810445370000059",
            "22":"0","24":"ЕНП","amount":{"minor":"1250050","currency":"RUB"},
            "documentDate":"2026-12-08","documentNumber":"42","kind":"BUDGET_ENP_58N",
            "orderId":id,"payeeAccount20":"03100643000000018500","payeeBik9":"017003983",
            "payeeInn":"7727406020","payeeName":"Казначейство России (ФНС России)",
            "payerAccount20":"40702810200000000001","payerBic":"044525225",
            "priority58n":5,"purpose":"ЕНП","vatCode":"NONE"
        })
    );
    assert_eq!(data["status"], "DRAFT");
    let ctx = f.local.1.get().expect("query tenant");
    let mut other = ctx.clone();
    other.org_id = OrgId::generate();
    assert_eq!(
        f.local
            .execute(
                &other,
                QueryRequest {
                    view_key: aifina_treasury::adapters::bank::payment_orders::VIEW.into(),
                    filters: json!({"orderId":id}),
                    cursor: None,
                    limit: 1
                }
            )
            .await
            .expect_err("foreign org")
            .status,
        403
    );

    let now = jiff::Timestamp::now().as_second();
    let claims = json!({"ability":"bank.draft.push_unsigned","orgId":ctx.org_id,"actorId":ctx.actor_id,"sessionId":ctx.session_id,"orderId":id,"amount":form.order.amount,"payeeAccount20":form.order.payee_account20,"issuedAt":now,"factor":"webauthn_passkey"});
    let bytes = canonicalize_jcs_bytes(&claims)?;
    let token = format!(
        "operator-mfa.{}.{}",
        URL_SAFE_NO_PAD.encode(&bytes),
        URL_SAFE_NO_PAD.encode(f.sk.sign(&bytes).to_bytes())
    );
    let push = format!("{path}/push-unsigned");
    let body = json!({"humanProofToken":token});
    let key = "unsigned-payment-key";
    let forged = json!({"humanProofToken":format!("{token}invalid")});
    let denied = |(status, raw): (u16, Vec<u8>)| -> Result<(), Error> {
        let p: Value = serde_json::from_slice(&raw)?;
        assert_eq!(status, 403, "{p}");
        assert_eq!(p["status"], 403);
        assert_eq!(p["code"], "aifina.auth.ai_execution_forbidden");
        assert_eq!(p["type"], "urn:axioma:problem:auth:ai-execution-forbidden");
        Ok(())
    };
    denied(call_with_key(&f.app, &push, Some(&forged), "", key).await?)?;
    let other_path = format!(
        "/api/v1/bank/payment-orders/{}/push-draft",
        PaymentId::generate()
    );
    denied(call_with_key(&f.app, &other_path, Some(&body), "", key).await?)?;
    f.state
        .authz
        .set_session_ai_delegated(ctx.session_id.as_str(), true);
    denied(call_with_key(&f.app, &push, Some(&body), "", key).await?)?;
    f.state
        .authz
        .set_session_ai_delegated(ctx.session_id.as_str(), false);
    let mut ai = f
        .state
        .lookup_bearer_session("operator")
        .expect("operator session");
    ai.actor_kind = ActorKind::Ai;
    f.state.register_bearer_session("assistant", ai);
    let r = f
        .app
        .clone()
        .oneshot(
            Request::post(&push)
                .header("Authorization", "Bearer assistant")
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", key)
                .body(Body::from(canonicalize_jcs_bytes(&body)?))?,
        )
        .await?;
    denied((
        r.status().as_u16(),
        r.into_body().collect().await?.to_bytes().to_vec(),
    ))?;
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), 0);
    let dest = json!({"account":form.order.payee_account20,"bic":form.order.payee_bik9});
    let dir = f
        ._dir
        .path()
        .join("preflight")
        .join(ctx.org_id.as_str())
        .join(payee.as_str());
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("2026-12-08.json"),
        canonicalize_jcs_bytes(&json!({
            "orgId":ctx.org_id,"payeeId":payee,"paymentDate":form.order.document_date,"observedAtMs":now*1000,"validUntilMs":(now+300)*1000,
            "accountBlocked":false,"redRisk":false,"npdStatus":"NOT_APPLICABLE","activeInn":form.order.payee_inn,"activeBic":form.order.payee_bik9,"owned":dest,"registered":dest
        }))?,
    )?;
    // Fail-closed: pushing an unapproved order without an execution-limit binding is rejected (409).
    let unapproved =
        call_with_key(&f.app, &push, Some(&body), "", "unsigned-unapproved-key").await?;
    assert_eq!(
        unapproved.0,
        409,
        "{}",
        String::from_utf8_lossy(&unapproved.1)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&unapproved.1)?["code"],
        "aifina.treasury.approval_required"
    );
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), 0);

    // Bind active approval and execution-limit guard through the production coordinator.
    {
        use crate::routes::bank_payment_orders::handoff::ApprovedOrderVersion;
        use aifina_core::PrefixedUlid;
        use aifina_treasury::{
            bdds_guard::LimitPolicy,
            budget_limits::{BudgetKind, BudgetLimitPool},
            execution_limit_guard::ExecutionLimitGuard,
        };
        let guard_key = format!("{}:bdds", f.org);
        let mut pool = BudgetLimitPool::new(
            f.org.clone(),
            BudgetKind::Bdds,
            "2026-12",
            PrefixedUlid::parse_with_prefix("bgl", "bgl_01J00000000000000000000042")?,
            Money::new(10_000_000, CurrencyCode::RUB)?,
            Money::new(10_000_000, CurrencyCode::RUB)?,
            LimitPolicy::Signal,
        )?;
        pool.set_execution_policy(LimitPolicy::Signal);
        let mut h = f.state.draft_handoffs.lock().expect("lock");
        h.register_guard(&guard_key, ExecutionLimitGuard::new(pool));
        h.bind_order_approval(
            &guard_key,
            &f.org,
            &id,
            ApprovedOrderVersion {
                order_version: 1,
                amount: form.order.amount,
                payee_account20: form.order.payee_account20.clone(),
                payee_verified: true,
                approved: true,
                cancelled: false,
                superseded_by: None,
                replaces_order_id: None,
            },
        );
    }

    let ack = call_with_key(&f.app, &push, Some(&body), "", key).await?;
    assert_eq!(ack.0, 202, "{}", String::from_utf8_lossy(&ack.1));
    wait_for(&f.host,"SELECT count(*) FROM bnk_payment_order_58n WHERE state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK' AND external_draft_id='external-17' AND bank_signoff_url='https://bank.test/drafts/17'").await?;
    let repeated = call_with_key(&f.app, &push, Some(&body), "", key).await?;
    for (status, raw) in [&ack, &repeated] {
        assert_eq!(*status, 202);
        let data = &serde_json::from_slice::<Value>(raw)?["data"];
        assert_eq!(data["status"], "QUEUED");
        assert_eq!(data["jobId"], json!(id.as_str()));
        assert_eq!(data["payment"], "unconfirmed");
    }
    assert_eq!(ack.1, repeated.1);
    assert_eq!(f.gateway.0.load(Ordering::SeqCst), 1);
    let tx = f.host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM bnk_statement_tx", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM fin_journal_entry", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    let request: String = tx.conn()?.query_row(
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=?1 AND id=?2",
        [f.org.as_str(), id.as_str()],
        |r| r.get(0),
    )?;
    assert!(!request.contains(&token));
    assert!(
        serde_json::from_str::<Value>(&request)?
            .get("humanProofToken")
            .is_none()
    );
    tx.commit()?;
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}});
    let request = Request::post("/mcp/v1")
        .header("Authorization", "Bearer operator")
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/list")
        .header("Mcp-Name", "-")
        .header("Content-Type", "application/json")
        .body(Body::from(canonicalize_jcs_bytes(&request)?))?;
    let response = f.app.clone().oneshot(request).await?;
    assert_eq!(response.status(), 200);
    let reply: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert!(
        reply["result"]["tools"]
            .as_array()
            .ok_or("missing tools")?
            .iter()
            .all(|tool| {
                let name = tool["name"].as_str().unwrap_or_default();
                !name.contains("bank.payment.")
                    && !name.contains("bank.draft.push")
                    && !name.contains("push_payment_order_draft")
            })
    );
    Ok(())
}
