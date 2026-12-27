use super::*;
use aifina_core::{BusinessDate, CurrencyCode, Money, PartyId, PrefixedUlid};
use aifina_store_sqlite::engines::bank::{
    order_58n_builder::PaymentHeader, order_58n_loader::PaymentRules, treasury_requests as keys,
};

#[tokio::test]
async fn treasury_request_smoke_http_approval_calendar_and_visibility() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let id = PaymentId::generate();
    let payee = PartyId::generate();
    let article = PrefixedUlid::generate("art")?;
    let dir = PrefixedUlid::generate("dir")?;
    let limit = PrefixedUlid::generate("lim")?;
    let form = PaymentRules::bundled()?.build_enp(PaymentHeader {
        id: id.clone(),
        number: "42".into(),
        date: BusinessDate::parse("2026-12-08")?,
        account: "40702810200000000001".into(),
        bic: "044525225".into(),
        amount: Money::new(1250050, CurrencyCode::RUB)?,
        vat_code: "NONE".into(),
        priority: 5,
    })?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute(
        "UPDATE bnk_account SET account_20=?1,bik_9=?2 WHERE org_id=?3 AND id=?4",
        [
            &form.order.payer_account20,
            &form.payer_bic,
            f.org.as_str(),
            f.account.as_str(),
        ],
    )?;
    db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',TRUE,'/')",[f.org.as_str(),dir.as_str()])?;
    db.execute("INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',TRUE,'/',TRUE,'CF_OP','DEDUCTIBLE_100')",[f.org.as_str(),article.as_str()])?;
    db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'COMPANY','Payee','payee','{}',TRUE,FALSE,'/')",[f.org.as_str(),payee.as_str()])?;
    tx.commit()?;
    let session = finance_session(&f)?;
    let now = jiff::Timestamp::now().as_second();
    let proof = HumanActorProof {
        actor_user_id: session.actor_id.clone(),
        session_id: session.session_id.clone(),
        proof_token: "treasury-approval".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    };
    f.state.register_human_actor_proof(proof);
    f.state.register_bearer_session("operator", session);
    let dest = json!({"account":form.order.payee_account20,"bic":form.order.payee_bik9});
    let folder = f
        ._dir
        .path()
        .join("preflight")
        .join(f.org.as_str())
        .join(payee.as_str());
    std::fs::create_dir_all(&folder)?;
    std::fs::write(
        folder.join("2026-12-08.json"),
        canonicalize_jcs_bytes(
            &json!({"orgId":f.org,"payeeId":payee,"paymentDate":form.order.document_date,
        "observedAtMs":now*1000,"validUntilMs":(now+300)*1000,"accountBlocked":false,"redRisk":false,"npdStatus":"NOT_APPLICABLE",
        "activeInn":form.order.payee_inn,"activeBic":form.order.payee_bik9,"owned":dest,"registered":dest}),
        )?,
    )?;
    let budget = json!({"id":limit,"directionId":dir,"articleId":article,"periodMonth":"2026-12","limit":{"minor":"1500000","currency":"RUB"},"policy":"BLOCKING_ESCALATE"});
    let r = f
        .app
        .clone()
        .oneshot(
            Request::put("/api/v1/treasury/bdds-limits")
                .header("Authorization", "Bearer operator")
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", "treasury-limit-set-01")
                .body(Body::from(canonicalize_jcs_bytes(&budget)?))?,
        )
        .await?;
    let status = r.status();
    assert_eq!(
        status,
        200,
        "{}",
        String::from_utf8_lossy(&r.into_body().collect().await?.to_bytes())
    );
    let body = json!({"id":id,"limitId":limit,"payerAccountId":f.account,"payeeId":payee,"payeeAccount":form.order.payee_account20,
        "plannedDay":form.order.document_date,"statutoryPriority21":5,"priorityBucket":2,"amount":form.order.amount,"form":form});
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/treasury/requests",
        Some(&body),
        "",
        "treasury-create-01",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let path = format!("/api/v1/treasury/requests/{id}/approve");
    let (status, raw) = call_with_key(
        &f.app,
        &path,
        Some(&json!({"humanProofToken":"treasury-approval"})),
        "",
        "treasury-four-eyes-01",
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.auth.sod_conflict"
    );
    f.state
        .authz
        .set_governance_mode(&f.org, SodGovernanceMode::SoloFasttrack);
    let (status, raw) = call_with_key(
        &f.app,
        &path,
        Some(&json!({"humanProofToken":"treasury-approval"})),
        "",
        "treasury-approve-01",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let (status, raw) = call(&f.app, "/api/v1/treasury/calendar", None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let cell = &serde_json::from_slice::<Value>(&raw)?["data"][0];
    assert_eq!(cell["outflow"], json!({"minor":"1250050","currency":"RUB"}));
    assert_eq!(cell["requests"][0]["id"], json!(id));
    assert_eq!(
        cell["requests"][0]["totalAmount"],
        json!({"minor":"1250050","currency":"RUB"})
    );
    assert_eq!(
        cell["requests"][0]["paid"],
        json!({"minor":"0","currency":"RUB"})
    );
    assert_eq!(
        cell["requests"][0]["usedAmount"],
        json!({"minor":"0","currency":"RUB"})
    );
    assert_eq!(
        cell["requests"][0]["reserveRemaining"],
        json!({"minor":"1250050","currency":"RUB"})
    );
    assert_eq!(cell["requests"][0]["payeeInn"], json!(form.order.payee_inn));
    assert_eq!(
        cell["requests"][0]["payeeAccount"],
        json!(form.order.payee_account20)
    );
    assert_eq!(cell["requests"][0]["basisKind"], json!("PAYMENT_ORDER"));
    assert_eq!(cell["requests"][0]["orderState"], json!("DRAFT"));
    assert_eq!(cell["requests"][0]["allocatedTxIds"], json!([]));
    assert_eq!(cell["requests"][0]["version"], json!(1));
    let (status, raw) = call(&f.app, "/api/v1/treasury/bdds-limits", None, "").await?;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["data"][0]["reserved"],
        cell["outflow"]
    );
    let mut scoped = f.local.1.get().ok_or("query context")?.clone();
    let read = async |ctx: &TenantCtx| -> Result<Value, Error> {
        Ok(f.local
            .execute(
                ctx,
                QueryRequest {
                    view_key: keys::CALENDAR.into(),
                    filters: json!({}),
                    limit: 100,
                    cursor: None,
                },
            )
            .await?
            .data)
    };
    scoped.visible_direction_ids = dir.to_string();
    assert_eq!(read(&scoped).await?[0], *cell);
    scoped.read_sensitive = false;
    assert_eq!(read(&scoped).await?, json!([]));
    scoped.read_sensitive = true;
    scoped.visible_direction_ids = PrefixedUlid::generate("dir")?.to_string();
    assert_eq!(read(&scoped).await?, json!([]));
    let tx = f.host.begin_immediate_write().await?;
    assert_eq!(tx.conn()?.query_row("SELECT count(*) FROM bnk_payment_order_58n WHERE id=?1 AND state='DRAFT' AND amount_minor=1250050",[id.as_str()],|r|r.get::<_,i64>(0))?,1);
    assert_eq!(tx.conn()?.query_row("SELECT count(*) FROM sys_audit_record WHERE object_id=?1 AND action='authz.sod.advisory_bypass'",[id.as_str()],|r|r.get::<_,i64>(0))?,1);
    let scheme = PrefixedUlid::generate("sch")?;
    tx.conn()?.execute(
        "UPDATE core_organization SET self_party_id=?2 WHERE id=?1",
        [f.org.as_str(), payee.as_str()],
    )?;
    tx.conn()?.execute("INSERT INTO party_identifier_scheme(id,created_at,scheme_key,validation) VALUES(?1,1,'ru.inn','')", [scheme.as_str()])?;
    tx.conn()?.execute("INSERT INTO party_identifier(id,org_id,created_at,party_id,scheme_id,value,source,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,?5,'registry',1,1)",
        [PrefixedUlid::generate("pid")?.as_str(),f.org.as_str(),payee.as_str(),scheme.as_str(),&form.order.payee_inn])?;
    tx.commit()?;
    scoped.active_role_id = "standalone_owner".into();
    scoped.visible_direction_ids = "*".into();
    let batch = |ids: &[PaymentId]| CommandEnvelope {
        command_key: keys::BATCH.into(),
        idempotency_key: PaymentId::generate().to_string(),
        payload: json!({"operation":"batch_build_payment_orders","requestIds":ids}),
    };
    let run = async |cmd| {
        keys::PREFLIGHT_DIR
            .scope(
                f._dir.path().join("preflight"),
                f.local.dispatch(&scoped, cmd),
            )
            .await
    };
    let receipt = run(batch(std::slice::from_ref(&id))).await?;
    assert_eq!(
        receipt.data["orders"],
        json!([{"orgId":f.org,"requestId":id,"amount":form.order.amount}])
    );
    let duplicate = run(batch(&[id.clone(), id]))
        .await
        .expect_err("repeated request");
    assert_eq!(
        duplicate.detail,
        "Missing, duplicate or mismatched batch identity"
    );
    Ok(())
}

#[tokio::test]
async fn treasury_approval_queue_and_live_contract_guards() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let id_draft = PaymentId::generate();
    let id_esc = PaymentId::generate();
    let id_bec = PaymentId::generate();
    let id_repl = PaymentId::generate();
    let payee = PartyId::generate();
    let article = PrefixedUlid::generate("art")?;
    let dir = PrefixedUlid::generate("dir")?;
    let limit = PrefixedUlid::generate("lim")?;
    let initiator = ActorId::generate();
    let form = PaymentRules::bundled()?.build_enp(PaymentHeader {
        id: id_draft.clone(),
        number: "51".into(),
        date: BusinessDate::parse("2026-12-08")?,
        account: "40702810200000000001".into(),
        bic: "044525225".into(),
        amount: Money::new(2_000_000, CurrencyCode::RUB)?,
        vat_code: "NONE".into(),
        priority: 5,
    })?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute(
        "UPDATE bnk_account SET account_20=?1,bik_9=?2 WHERE org_id=?3 AND id=?4",
        [
            &form.order.payer_account20,
            &form.payer_bic,
            f.org.as_str(),
            f.account.as_str(),
        ],
    )?;
    db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',TRUE,'/')",[f.org.as_str(),dir.as_str()])?;
    db.execute("INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',TRUE,'/',TRUE,'CF_OP','DEDUCTIBLE_100')",[f.org.as_str(),article.as_str()])?;
    db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'COMPANY','Payee Alpha','payee alpha','{}',TRUE,FALSE,'/')",[f.org.as_str(),payee.as_str()])?;
    db.execute("INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',10000000,9000000,0,'SIGNAL')",[f.org.as_str(),limit.as_str()])?;
    db.execute("INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2026-12')",[f.org.as_str(),limit.as_str(),dir.as_str(),article.as_str()])?;
    for (rid, state, hold) in [
        (&id_draft, "DRAFT", 0_i64),
        (&id_esc, "ESCALATED_CFO", 0_i64),
        (&id_bec, "BEC_HOLD", 1_i64),
    ] {
        db.execute(
            "INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state,bec_quarantine_hold)
             VALUES(?1,?2,?3,?4,?5,?6,?7,'RUB','2026-12-08',5,2,2000000,0,?8,?9)",
            rusqlite::params![
                f.org.as_str(),
                rid.as_str(),
                limit.as_str(),
                f.account.as_str(),
                payee.as_str(),
                initiator.as_str(),
                form.order.payee_account20.as_str(),
                state,
                hold,
            ],
        )?;
    }
    db.execute(
        "INSERT INTO trs_payment_instruction(org_id,id,form_jcs) VALUES(?1,?2,?3)",
        [
            f.org.as_str(),
            id_draft.as_str(),
            &aifina_core::canonicalize_jcs_string(&form)?,
        ],
    )?;
    tx.commit()?;

    let session = finance_session(&f)?;
    let now = jiff::Timestamp::now().as_second();
    f.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: session.actor_id.clone(),
        session_id: session.session_id.clone(),
        proof_token: "queue-approval".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    });
    f.state.register_bearer_session("operator", session);
    let dest = json!({"account":form.order.payee_account20,"bic":form.order.payee_bik9});
    let folder = f
        ._dir
        .path()
        .join("preflight")
        .join(f.org.as_str())
        .join(payee.as_str());
    std::fs::create_dir_all(&folder)?;
    std::fs::write(
        folder.join("2026-12-08.json"),
        canonicalize_jcs_bytes(&json!({
            "orgId":f.org,"payeeId":payee,"paymentDate":form.order.document_date,
            "observedAtMs":now*1000,"validUntilMs":(now+300)*1000,
            "accountBlocked":false,"redRisk":false,"npdStatus":"NOT_APPLICABLE",
            "activeInn":form.order.payee_inn,"activeBic":form.order.payee_bik9,
            "owned":dest,"registered":dest
        }))?,
    )?;

    // 1. Calendar must still exclude DRAFT, ESCALATED_CFO, BEC_HOLD.
    let (status, raw) = call(&f.app, "/api/v1/treasury/calendar", None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(serde_json::from_slice::<Value>(&raw)?["data"], json!([]));

    // 2. Approval queue returns all three pending/held requests with full payee/account/limit math.
    let (status, raw) = call(&f.app, "/api/v1/treasury/approval-queue", None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let q_data = serde_json::from_slice::<Value>(&raw)?["data"].clone();
    let reqs = q_data["requests"].as_array().ok_or("requests array")?;
    assert_eq!(reqs.len(), 3);
    let draft_row = reqs
        .iter()
        .find(|r| r["requestId"] == json!(id_draft))
        .ok_or("draft row")?;
    assert_eq!(draft_row["payeeId"], json!(payee));
    assert_eq!(draft_row["payeeName"], json!("Payee Alpha"));
    assert_eq!(draft_row["payeeAccount"], json!(form.order.payee_account20));
    assert_eq!(draft_row["payeeVerified"], json!(true));
    assert_eq!(
        draft_row["availableBefore"],
        json!({"minor":"1000000","currency":"RUB"})
    );
    assert_eq!(
        draft_row["overrunAmount"],
        json!({"minor":"1000000","currency":"RUB"})
    );
    assert!(draft_row["budgetRevisionNo"].is_null());
    let esc_row = reqs
        .iter()
        .find(|r| r["requestId"] == json!(id_esc))
        .ok_or("escalated row")?;
    assert_eq!(esc_row["state"], json!("ESCALATED_CFO"));
    assert_eq!(esc_row["nextApproverRole"], json!("cfo"));
    let bec_row = reqs
        .iter()
        .find(|r| r["requestId"] == json!(id_bec))
        .ok_or("bec row")?;
    assert_eq!(bec_row["state"], json!("BEC_HOLD"));
    assert_eq!(bec_row["payeeVerified"], json!(false));

    // 3. Approve with empty bankAccount MUST be rejected with 422 by live treasury::bind.
    let approve_path = format!("/api/v1/treasury/requests/{id_draft}/approve");
    let (status, raw) = call_with_key(
        &f.app,
        &approve_path,
        Some(&json!({
            "id": id_draft,
            "resourceId": id_draft,
            "amount": form.order.amount,
            "bankAccount": "",
            "humanProofToken": "queue-approval",
        })),
        "",
        "approve-empty-acc",
    )
    .await?;
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&raw));

    // 4. Approve with exact payeeAccount from approval-queue (and no bogus budgetRevisionNo) succeeds.
    let (status, raw) = call_with_key(
        &f.app,
        &approve_path,
        Some(&json!({
            "id": id_draft,
            "resourceId": id_draft,
            "amount": form.order.amount,
            "bankAccount": draft_row["payeeAccount"],
            "humanProofToken": "queue-approval",
        })),
        "",
        "approve-exact-acc",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["data"]["status"],
        json!("APPROVED_IN_CALENDAR")
    );

    // 5. Reject escalation via live metadata command path succeeds and appears in queue history.
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/metadata/commands/treasury.payment_request.reject_escalation",
        Some(&json!({
            "id": id_esc,
            "attemptKey": "att-reject-esc-1",
            "reason": "over budget limit",
            "humanProofToken": "queue-approval",
        })),
        "",
        "att-reject-esc-1",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let (status, raw) = call(&f.app, "/api/v1/treasury/approval-queue", None, "").await?;
    assert_eq!(status, 200);
    let hist = serde_json::from_slice::<Value>(&raw)?["data"]["history"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        hist.iter()
            .any(|h| h["attemptKey"] == json!("att-reject-esc-1")
                && h["reason"] == json!("over budget limit"))
    );

    // 6. cancel_and_replace with empty newPayeeId or invalid _r2 PaymentId MUST fail with 422.
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/metadata/commands/treasury.payment_request.cancel_and_replace",
        Some(&json!({
            "id": id_draft,
            "newRequestId": id_repl,
            "attemptKey": "att-replace-bad-payee",
            "newAmount": {"minor":"2100000","currency":"RUB"},
            "newPayeeId": "",
            "newPayeeAccount": form.order.payee_account20,
            "becVerified": false,
            "humanProofToken": "queue-approval",
        })),
        "",
        "att-replace-bad-payee",
    )
    .await?;
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&raw));

    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/metadata/commands/treasury.payment_request.cancel_and_replace",
        Some(&json!({
            "id": id_draft,
            "newRequestId": format!("{id_draft}_r2"),
            "attemptKey": "att-replace-bad-id",
            "newAmount": {"minor":"2100000","currency":"RUB"},
            "newPayeeAccount": form.order.payee_account20,
            "becVerified": false,
            "humanProofToken": "queue-approval",
        })),
        "",
        "att-replace-bad-id",
    )
    .await?;
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&raw));

    // 7. cancel_and_replace with omitted newPayeeId and valid PaymentId succeeds.
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/metadata/commands/treasury.payment_request.cancel_and_replace",
        Some(&json!({
            "id": id_draft,
            "newRequestId": id_repl,
            "attemptKey": "att-replace-ok-001",
            "newAmount": {"minor":"2100000","currency":"RUB"},
            "newPayeeAccount": form.order.payee_account20,
            "becVerified": false,
            "humanProofToken": "queue-approval",
        })),
        "",
        "att-replace-ok-001",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let repl_data = serde_json::from_slice::<Value>(&raw)?["data"].clone();
    assert_eq!(repl_data["newRequestId"], json!(id_repl));
    assert_eq!(repl_data["newStatus"], json!("BEC_HOLD"));
    Ok(())
}

pub(super) fn finance_session(f: &BankFixture) -> Result<BearerSession, Error> {
    persona_session(f, PersonaId::Cfo)
}
pub(super) fn persona_session(f: &BankFixture, role: PersonaId) -> Result<BearerSession, Error> {
    let mut session = f
        .state
        .lookup_bearer_session("operator")
        .ok_or("operator")?;
    session.actor_id = ActorId::generate();
    session.session_id = SessionId::generate();
    session.active_role_id = role.as_str().into();
    f.state.authz.grant_role(
        UserRoleAssignment {
            id: "finance".into(),
            org_id: f.org.clone(),
            user_id: session.actor_id.to_string(),
            role_id: role.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "treasury smoke".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(session)
}

async fn bearer_call(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&Value>,
    idem_key: Option<&str>,
) -> Result<(u16, Option<String>, Vec<u8>), Error> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json");
    if let Some(key) = idem_key {
        builder = builder.header("Idempotency-Key", key);
    }
    let req = builder.body(Body::from(
        body.map(canonicalize_jcs_bytes)
            .transpose()?
            .unwrap_or_default(),
    ))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let replayed = resp
        .headers()
        .get("X-Idempotency-Replayed")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, replayed, bytes))
}

fn seed_deferral_grant(
    db: &aifina_store_sqlite::rusqlite::Connection,
    org_id: &OrgId,
    actor_id: &ActorId,
    can_request: bool,
    can_decide: bool,
    basis_accessible: bool,
    policy_epoch: u64,
    now_ms: i64,
) -> Result<(), Error> {
    let key = format!("treasury.deferral.grant.{actor_id}");
    let val = canonicalize_jcs_bytes(&json!({
        "canRequest": can_request,
        "canDecide": can_decide,
        "basisAccessible": basis_accessible,
        "policyEpoch": policy_epoch,
    }))?;
    let val_str = String::from_utf8(val)?;
    let id = PrefixedUlid::generate("cfg")?;
    db.execute(
        "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
         VALUES(?1,?2,?3,?4,?5,'json',?6,?3) \
         ON CONFLICT(org_id,key) DO UPDATE SET value=excluded.value,declaration_version=excluded.declaration_version,updated_at=excluded.updated_at",
        aifina_store_sqlite::rusqlite::params![id.as_str(), org_id.as_str(), now_ms, key, val_str, policy_epoch as i64],
    )?;
    Ok(())
}

#[tokio::test]
async fn treasury_deferral_http_request_lookup_decide_and_authz() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let maker = persona_session(&f, PersonaId::BankTreasuryOperator)?;
    let treasurer = persona_session(&f, PersonaId::Cfo)?;
    let ungranted = persona_session(&f, PersonaId::BankTreasuryOperator)?;
    let maker_id = maker.actor_id.clone();
    let treasurer_id = treasurer.actor_id.clone();
    f.state.register_bearer_session("maker", maker);
    f.state.register_bearer_session("treasurer", treasurer);
    f.state.register_bearer_session("ungranted", ungranted);

    let dir = PrefixedUlid::generate("dir")?;
    let art = PrefixedUlid::generate("art")?;
    let payee = PartyId::generate();
    let lim = PrefixedUlid::generate("lim")?;
    let rev = PrefixedUlid::generate("brv")?;
    let pay_rent = PaymentId::generate();
    let pay_supply = PaymentId::generate();
    let snap = PrefixedUlid::generate("snp")?;
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let digest = "sha256:0000000000000000000000000000000000000000000000000000000000000001";

    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(&aifina_schema_gen::budget_version_tables::upgrade_sql(
            false,
        )?)?;
        let org = f.org.as_str();
        db.execute(
            "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Rent','rent',TRUE,'/')",
            [org, dir.as_str()],
        )?;
        db.execute(
            "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100')",
            [org, art.as_str()],
        )?;
        db.execute(
            "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'COMPANY','Landlord','landlord','{}',TRUE,FALSE,'/')",
            [org, payee.as_str()],
        )?;
        db.execute(
            "INSERT INTO bnk_daily_balance(id,org_id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status) \
             VALUES('bdb_01JDEFER000000000000000001',?1,?2,'2026-12-28','RUB',28000000,0,0,28000000,28000000,0,0,'RECONCILED')",
            [org, f.account.as_str()],
        )?;
        db.execute(
            "INSERT INTO trs_bdds_limit(id,org_id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',60000000,47000000,7000000,'BLOCKING_ESCALATE')",
            [lim.as_str(), org],
        )?;
        db.execute(
            "INSERT INTO trs_budget_scope(id,org_id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2026-12')",
            [lim.as_str(), org, dir.as_str(), art.as_str()],
        )?;
        db.execute(
            "INSERT INTO trs_budget_revision(id,org_id,limit_id,revision_no,schema_version,period_month,period_start_day,period_end_day,currency_code,plan_limit_minor,execution_limit_minor,policy,execution_policy,author_principal_id,basis_ref,policy_epoch,attempt_key,intent_digest,published_at_ms) \
             VALUES(?1,?2,?3,1,1,'2026-12','2026-12-01','2026-12-31','RUB',60000000,60000000,'BLOCKING_ESCALATE','BLOCKING_ESCALATE',?4,'dec_plan_v1',7,'pub-dec-2026-v1',?5,?6)",
            aifina_store_sqlite::rusqlite::params![rev.as_str(), org, lim.as_str(), treasurer_id.as_str(), digest, now_ms],
        )?;
        db.execute(
            "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,split_status,updated_at_ms) \
             VALUES(?1,?2,'RUB',1,?3,1,47000000,47000000,7000000,'VERIFIED',?4)",
            aifina_store_sqlite::rusqlite::params![lim.as_str(), org, rev.as_str(), now_ms],
        )?;
        // Z125 baseline: rent 18M (7M paid, 11M remaining) + supply 36M on 2026-12-28.
        db.execute(
            "INSERT INTO trs_payment_request(id,org_id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold) \
             VALUES(?1,?2,?3,?4,?5,?6,'40702810999999999239','RUB','2026-12-28',5,1,18000000,'{}',7000000,'PARTIALLY_PAID',0)",
            aifina_store_sqlite::rusqlite::params![pay_rent.as_str(), org, lim.as_str(), f.account.as_str(), payee.as_str(), maker_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO trs_payment_request(id,org_id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold) \
             VALUES(?1,?2,?3,?4,?5,?6,'40702810999999999240','RUB','2026-12-28',5,2,36000000,'{}',0,'APPROVED_IN_CALENDAR',0)",
            aifina_store_sqlite::rusqlite::params![pay_supply.as_str(), org, lim.as_str(), f.account.as_str(), payee.as_str(), maker_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO trs_cash_forecast_snap(id,org_id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs) \
             VALUES(?1,?2,'2026-12-20',30,'RUB',28000000,0,-19000000,-19000000,-19000000,'2026-12-28','2026-12-28','2026-12-28','[]','Z125','[]','[]')",
            [snap.as_str(), org],
        )?;
        seed_deferral_grant(db, &f.org, &maker_id, true, false, true, 7, now_ms)?;
        seed_deferral_grant(db, &f.org, &treasurer_id, false, true, true, 7, now_ms)?;
        tx.commit()?;
    }

    let attempt_key = "def_http_z139_rent_01";
    let req_body = json!({
        "attemptKey": attempt_key,
        "obligationId": pay_rent,
        "sourceDay": "2026-12-28",
        "requestedDay": "2026-12-30",
        "reason": "Согласовано с арендодателем",
        "snapshotId": snap,
        "requestedRemainder": {"minor": "11000000", "currency": "RUB"}
    });

    // 1. Negative: actor without deferral grant -> 403 and planned_day untouched.
    let (status, _, raw) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/deferrals",
        "ungranted",
        Some(&req_body),
        Some("defer-ungranted-01"),
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));

    // 2. Register deferral request via POST /api/v1/treasury/deferrals -> 201 PENDING_TREASURER.
    let (status, replayed, raw1) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/deferrals",
        "maker",
        Some(&req_body),
        Some(attempt_key),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw1));
    assert_eq!(replayed.as_deref(), Some("false"));
    let created: Value = serde_json::from_slice(&raw1)?;
    let d = &created["data"];
    assert_eq!(d["attemptKey"], attempt_key);
    assert_eq!(d["orgId"], f.org.as_str());
    assert_eq!(d["obligationId"], pay_rent.as_str());
    assert_eq!(d["originalDay"], "2026-12-28");
    assert_eq!(d["requestedDay"], "2026-12-30");
    assert_eq!(d["effectiveDay"], "2026-12-28");
    assert_eq!(d["status"], "PENDING_TREASURER");
    assert_eq!(d["linkConfirmed"], true);
    assert_eq!(
        d["currentRemainder"],
        json!({"minor":"11000000","currency":"RUB"})
    );
    assert_eq!(d["latestSnapshotId"], snap.as_str());
    assert!(
        d["deferralId"]
            .as_str()
            .is_some_and(|s| s.starts_with("dfr_"))
    );

    // 3. Idempotent replay with same Idempotency-Key -> byte-for-byte identical response.
    let (status, replayed, raw2) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/deferrals",
        "maker",
        Some(&req_body),
        Some(attempt_key),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw2));
    assert_eq!(replayed.as_deref(), Some("true"));
    assert_eq!(raw1, raw2);

    // 4. Payload mismatch for existing attemptKey under a new Idempotency-Key -> 409.
    let mut bad_body = req_body.clone();
    bad_body["requestedDay"] = json!("2026-12-31");
    let (status, _, raw) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/deferrals",
        "maker",
        Some(&bad_body),
        Some("defer-conflict-01"),
    )
    .await?;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&raw));

    // 5. GET /api/v1/treasury/deferrals/{attemptKey}: found & missing (data: null).
    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/deferrals/{attempt_key}"),
        "maker",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let found: Value = serde_json::from_slice(&raw)?;
    assert_eq!(found["data"]["status"], "PENDING_TREASURER");
    assert_eq!(found["data"]["effectiveDay"], "2026-12-28");
    assert_eq!(
        found["data"]["currentRemainder"],
        json!({"minor":"11000000","currency":"RUB"})
    );

    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        "/api/v1/treasury/deferrals/nonexistent_attempt_key",
        "maker",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(serde_json::from_slice::<Value>(&raw)?["data"], Value::Null);

    // 6. Negative: maker cannot decide (403).
    let decide_body = json!({
        "attemptKey": attempt_key,
        "approve": true,
        "decisionReason": "Одобрено по проверке БД"
    });
    let (status, _, raw) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/deferrals/decide",
        "maker",
        Some(&decide_body),
        Some("decide-forbidden-01"),
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));

    // 7. Treasurer approves via POST /api/v1/treasury/deferrals/decide with NO client guard flags.
    let (status, replayed, raw_dec1) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/deferrals/decide",
        "treasurer",
        Some(&decide_body),
        Some("decide-approve-01"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw_dec1));
    assert_eq!(replayed.as_deref(), Some("false"));
    let dec: Value = serde_json::from_slice(&raw_dec1)?;
    let dd = &dec["data"];
    assert_eq!(dd["status"], "APPROVED");
    assert_eq!(dd["effectiveDay"], "2026-12-30");
    assert_eq!(dd["decidedBy"], treasurer_id.as_str());
    assert_eq!(
        dd["paidRPreserved"],
        json!({"minor":"7000000","currency":"RUB"})
    );
    assert_eq!(dd["calendar"]["firstNegativeDay"], "2026-12-28");
    assert_eq!(
        dd["calendar"]["firstNegativeClosing"],
        json!({"minor":"-8000000","currency":"RUB"})
    );
    assert_eq!(dd["calendar"]["minDay"], "2026-12-30");
    assert_eq!(
        dd["calendar"]["minClosing"],
        json!({"minor":"-19000000","currency":"RUB"})
    );

    // 8. Replay decide -> byte-for-byte identical response.
    let (status, replayed, raw_dec2) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/deferrals/decide",
        "treasurer",
        Some(&decide_body),
        Some("decide-approve-01"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw_dec2));
    assert_eq!(replayed.as_deref(), Some("true"));
    assert_eq!(raw_dec1, raw_dec2);

    // 9. Lookup after approve reflects APPROVED + dateHistory length 2 + DB invariants.
    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/deferrals/{attempt_key}"),
        "treasurer",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let after: Value = serde_json::from_slice(&raw)?;
    assert_eq!(after["data"]["status"], "APPROVED");
    assert_eq!(after["data"]["effectiveDay"], "2026-12-30");
    assert_eq!(
        after["data"]["dateHistory"].as_array().map(Vec::len),
        Some(2)
    );

    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM trs_payment_request WHERE org_id=?1",
                [f.org.as_str()],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        assert_eq!(
            db.query_row(
                "SELECT planned_day || ':' || paid_minor FROM trs_payment_request WHERE org_id=?1 AND id=?2",
                [f.org.as_str(), pay_rent.as_str()],
                |r| r.get::<_, String>(0)
            )?,
            "2026-12-30:7000000"
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM org_setting WHERE org_id=?1 AND key=?2",
                [
                    f.org.as_str(),
                    format!("treasury.deferral.attempt.{attempt_key}").as_str()
                ],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM sys_audit_record WHERE org_id=?1 AND object_id=?2 AND action IN ('treasury.calendar.deferral.request','treasury.calendar.deferral.decide')",
                [f.org.as_str(), pay_rent.as_str()],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        // Revoke maker basis access to verify lookup fails closed with 403.
        seed_deferral_grant(db, &f.org, &maker_id, false, false, false, 8, now_ms + 1)?;
        tx.commit()?;
    }

    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/deferrals/{attempt_key}"),
        "maker",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));

    Ok(())
}

#[tokio::test]
async fn budget_plan_fact_and_publish_http_z133_and_action_result_recovery() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let dir = PrefixedUlid::generate("dir")?;
    let article = PrefixedUlid::generate("art")?;
    let limit = PrefixedUlid::generate("lim")?;
    let rev_v1 = PrefixedUlid::generate("brv")?;
    let op_v1 = PrefixedUlid::generate("bop")?;
    let rev_v2 = PrefixedUlid::generate("brv")?;
    let op_v2 = PrefixedUlid::generate("bop")?;
    let rev_conflict = PrefixedUlid::generate("brv")?;
    let op_conflict = PrefixedUlid::generate("bop")?;
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(&aifina_schema_gen::budget_version_tables::upgrade_sql(
            false,
        )?)?;
        db.execute(
            "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',TRUE,'/')",
            [f.org.as_str(), dir.as_str()],
        )?;
        db.execute(
            "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',TRUE,'/',TRUE,'CF_OP','DEDUCTIBLE_100')",
            [f.org.as_str(), article.as_str()],
        )?;
        tx.commit()?;
    }
    let session = finance_session(&f)?;
    f.state.register_bearer_session("cfo", session.clone());

    let publish_v1 = json!({
        "id": limit,
        "revisionId": rev_v1,
        "operationId": op_v1,
        "directionId": dir,
        "articleId": article,
        "periodMonth": "2026-12",
        "periodStartDay": "2026-12-01",
        "periodEndDay": "2026-12-31",
        "limit": {"minor": "10000000", "currency": "RUB"},
        "policy": "SIGNAL",
        "executionLimit": {"minor": "8000000", "currency": "RUB"},
        "executionPolicy": "BLOCKING_ESCALATE",
        "basisRef": "Бюджет декабря v1",
        "expectedRevisionNo": Value::Null,
        "attemptKey": "att_http_dec_v1_0001",
        "schemaVersion": 1,
    });

    // 0. Negative boundary guard: client-supplied `policyEpoch` must be rejected with 400.
    let mut with_epoch = publish_v1.clone();
    with_epoch["policyEpoch"] = json!(session.policy_epoch);
    let (status, _, raw_bad) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&with_epoch),
        Some("att_http_epoch_forbidden"),
    )
    .await?;
    assert_eq!(status, 400, "{}", String::from_utf8_lossy(&raw_bad));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw_bad)?["code"],
        "aifina.validation.boundary_arg_forbidden"
    );

    // 1. Publish v1 -> 201, revisionNo = 1, effects = 1.
    let (status, replayed, raw1) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&publish_v1),
        Some("att_http_dec_v1_0001"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw1));
    assert_eq!(replayed.as_deref(), Some("false"));
    let v1: Value = serde_json::from_slice(&raw1)?;
    assert_eq!(v1["data"]["revisionNo"], 1);
    assert_eq!(v1["data"]["result"], "published");
    assert_eq!(v1["data"]["effects"], 1);
    assert_eq!(v1["data"]["planLimit"]["minor"], "10000000");
    assert_eq!(v1["data"]["executionPolicy"], "BLOCKING_ESCALATE");

    // 2. Idempotent replay -> identical response with X-Idempotency-Replayed: true.
    let (status, replayed, raw2) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&publish_v1),
        Some("att_http_dec_v1_0001"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw2));
    assert_eq!(replayed.as_deref(), Some("true"));
    assert_eq!(raw1, raw2);

    // 3. GET /bdds-limits returns the published limit with currency.
    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        "/api/v1/treasury/bdds-limits",
        "cfo",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let list: Value = serde_json::from_slice(&raw)?;
    assert_eq!(list["data"][0]["id"], limit.as_str());
    assert_eq!(list["data"][0]["limit"]["currency"], "RUB");

    // 4. GET plan-fact for December (published) and January (no_plan).
    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        &format!(
            "/api/v1/treasury/bdds-limits/{limit}/plan-fact?schemaVersion=1&periodMonth=2026-12"
        ),
        "cfo",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let dec: Value = serde_json::from_slice(&raw)?;
    assert_eq!(dec["data"]["planStatus"], "published");
    assert_eq!(dec["data"]["plan"]["minor"], "10000000");
    assert_eq!(dec["data"]["selectedRevision"]["revisionNo"], 1);
    assert_eq!(
        dec["data"]["selectedRevision"]["executionPolicy"],
        "BLOCKING_ESCALATE"
    );

    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        &format!(
            "/api/v1/treasury/bdds-limits/{limit}/plan-fact?schemaVersion=1&periodMonth=2027-01"
        ),
        "cfo",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let jan_empty: Value = serde_json::from_slice(&raw)?;
    assert_eq!(jan_empty["data"]["planStatus"], "no_plan");
    assert!(jan_empty["data"]["selectedRevision"].is_null());

    // 5. Publish January v2 -> revisionNo = 2.
    let publish_v2 = json!({
        "id": limit,
        "revisionId": rev_v2,
        "operationId": op_v2,
        "directionId": dir,
        "articleId": article,
        "periodMonth": "2027-01",
        "periodStartDay": "2027-01-01",
        "periodEndDay": "2027-01-31",
        "limit": {"minor": "12000000", "currency": "RUB"},
        "policy": "BLOCKING_ESCALATE",
        "executionLimit": {"minor": "9000000", "currency": "RUB"},
        "executionPolicy": "BLOCKING_ESCALATE",
        "basisRef": "Бюджет января v2",
        "expectedRevisionNo": 1,
        "attemptKey": "att_http_jan_v2_0002",
        "schemaVersion": 1,
    });
    let (status, _, raw) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&publish_v2),
        Some("att_http_jan_v2_0002"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let v2: Value = serde_json::from_slice(&raw)?;
    assert_eq!(v2["data"]["revisionNo"], 2);
    assert_eq!(v2["data"]["planLimit"]["minor"], "12000000");

    // 6. Stale concurrent publish with expectedRevisionNo = 1 -> 409 conflict.
    let mut conflict = publish_v2.clone();
    conflict["revisionId"] = json!(rev_conflict);
    conflict["operationId"] = json!(op_conflict);
    conflict["attemptKey"] = json!("att_http_jan_conflict_03");
    conflict["limit"] = json!({"minor": "13000000", "currency": "RUB"});
    let (status, _, raw) = bearer_call(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&conflict),
        Some("att_http_jan_conflict_03"),
    )
    .await?;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.treasury.budget_revision_conflict"
    );

    // 7. GET history returns both revisions & 2 committed operations.
    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/bdds-limits/{limit}/history?schemaVersion=1"),
        "cfo",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let hist: Value = serde_json::from_slice(&raw)?;
    assert_eq!(hist["data"]["revisions"].as_array().map(Vec::len), Some(2));
    assert_eq!(hist["data"]["operations"].as_array().map(Vec::len), Some(2));

    // 8. B38/B46b action_results recovery endpoint verifies attemptKey.
    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        "/api/v1/actions/att_http_jan_v2_0002/result?commandKey=treasury.bdds_limit.publish",
        "cfo",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let ar: Value = serde_json::from_slice(&raw)?;
    assert_eq!(ar["result"], "accepted");
    assert_eq!(ar["effects"], 1);
    assert_eq!(ar["idempotencyReplayed"], true);

    // 9. Compatibility gates: 0.9 allows GET but blocks POST (426); 0.1-legacy blocks GET (426).
    let req_09_get = Request::get(
        "/api/v1/actions/att_http_jan_v2_0002/result?commandKey=treasury.bdds_limit.publish",
    )
    .header("Authorization", "Bearer cfo")
    .header("X-Aifina-Client-Version", "0.9")
    .body(Body::empty())?;
    let r = f.app.clone().oneshot(req_09_get).await?;
    assert_eq!(r.status(), 200);

    let req_09_post = Request::post("/api/v1/treasury/bdds-limits/publish")
        .header("Authorization", "Bearer cfo")
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "att_http_09_blocked_04")
        .header("X-Aifina-Client-Version", "0.9")
        .body(Body::from(canonicalize_jcs_bytes(&conflict)?))?;
    let r = f.app.clone().oneshot(req_09_post).await?;
    assert_eq!(r.status(), 426);

    let req_legacy = Request::get(
        "/api/v1/actions/att_http_jan_v2_0002/result?commandKey=treasury.bdds_limit.publish",
    )
    .header("Authorization", "Bearer cfo")
    .header("X-Aifina-Client-Version", "0.1-legacy")
    .body(Body::empty())?;
    let r = f.app.clone().oneshot(req_legacy).await?;
    assert_eq!(r.status(), 426);

    // 10. Revoked/mismatched policy_epoch on action_results fails closed:
    //     expectedPolicyEpoch mismatch -> 403 permission_revoked; stale session epoch -> 409.
    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        "/api/v1/actions/att_http_jan_v2_0002/result?commandKey=treasury.bdds_limit.publish&expectedPolicyEpoch=2",
        "cfo",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.auth.permission_revoked"
    );

    let mut revoked = session.clone();
    revoked.policy_epoch += 1;
    f.state.register_bearer_session("cfo_revoked", revoked);
    let (status, _, raw) = bearer_call(
        &f.app,
        "GET",
        "/api/v1/actions/att_http_jan_v2_0002/result?commandKey=treasury.bdds_limit.publish",
        "cfo_revoked",
        None,
        None,
    )
    .await?;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.auth.policy_epoch_stale"
    );

    Ok(())
}

async fn bearer_call_with_version(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&Value>,
    idem_key: Option<&str>,
    client_version: Option<&str>,
) -> Result<(u16, Option<String>, Vec<u8>), Error> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("AiFina-Version", "2026-10-01");
    if let Some(key) = idem_key {
        builder = builder.header("Idempotency-Key", key);
    }
    if let Some(ver) = client_version {
        builder = builder.header("X-Aifina-Client-Version", ver);
    }
    let req = builder.body(Body::from(
        body.map(canonicalize_jcs_bytes)
            .transpose()?
            .unwrap_or_default(),
    ))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let replayed = resp
        .headers()
        .get("X-Idempotency-Replayed")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, replayed, bytes))
}

#[tokio::test]
async fn treasury_budget_publish_history_plan_fact_and_recovery_http() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let cfo = persona_session(&f, PersonaId::Cfo)?;
    let reader = persona_session(&f, PersonaId::BankTreasuryOperator)?;
    let other_cfo = persona_session(&f, PersonaId::Cfo)?;
    let cfo_id = cfo.actor_id.clone();
    f.state.register_bearer_session("cfo", cfo);
    f.state.register_bearer_session("reader", reader);
    f.state.register_bearer_session("other_cfo", other_cfo);

    let dir = PrefixedUlid::generate("dir")?;
    let art = PrefixedUlid::generate("art")?;
    let lim = PrefixedUlid::generate("lim")?;
    let rev_v1 = PrefixedUlid::generate("brv")?;
    let op_v1 = PrefixedUlid::generate("bop")?;
    let rev_v2 = PrefixedUlid::generate("brv")?;
    let op_v2 = PrefixedUlid::generate("bop")?;
    let rev_bad = PrefixedUlid::generate("brv")?;
    let op_bad = PrefixedUlid::generate("bop")?;
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(&aifina_schema_gen::budget_version_tables::upgrade_sql(
            false,
        )?)?;
        let org = f.org.as_str();
        db.execute(
            "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',TRUE,'/')",
            [org, dir.as_str()],
        )?;
        db.execute(
            "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'OpEx','opex',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100')",
            [org, art.as_str()],
        )?;
        tx.commit()?;
    }

    let dec_attempt = "pub_http_dec_2026_001";
    let dec_body = json!({
        "id": lim,
        "revisionId": rev_v1,
        "operationId": op_v1,
        "directionId": dir,
        "articleId": art,
        "periodMonth": "2026-12",
        "periodStartDay": "2026-12-01",
        "periodEndDay": "2026-12-31",
        "limit": {"minor": "10000000", "currency": "RUB"},
        "policy": "SIGNAL",
        "executionLimit": {"minor": "10000000", "currency": "RUB"},
        "executionPolicy": "BLOCKING_ESCALATE",
        "basisRef": "Утверждение декабря v1",
        "expectedRevisionNo": Value::Null,
        "attemptKey": dec_attempt,
        "schemaVersion": 1
    });

    // 0. Negative: client-supplied policyEpoch is rejected at the API boundary -> 400.
    let mut epoch_body = dec_body.clone();
    epoch_body["policyEpoch"] = json!(1);
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&epoch_body),
        Some("pub-boundary-epoch-01"),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 400, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.validation.boundary_arg_forbidden"
    );

    // 1. Negative: role without treasury.bdds_limit.manage -> 403.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "reader",
        Some(&dec_body),
        Some("pub-reader-forbidden-01"),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));

    // 2. Negative: invalid PrefixedUlid values (regression guard for B47B-HTTP-01) -> 422.
    let mut invalid_id_body = dec_body.clone();
    invalid_id_body["revisionId"] = json!("brv_pub_2027_01_001");
    invalid_id_body["operationId"] = json!("bop_pub_2027_01_001");
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&invalid_id_body),
        Some("pub-invalid-ulid-01"),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&raw));

    // 3. Negative: old client v0.9 cannot publish -> 426.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&dec_body),
        Some("pub-old-client-01"),
        Some("0.9"),
    )
    .await?;
    assert_eq!(status, 426, "{}", String::from_utf8_lossy(&raw));

    // 4. CFO publishes Dec v1 -> 201 (exercises authz_cqrs ApprovalContext for treasury::PUBLISH).
    let (status, replayed, raw1) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&dec_body),
        Some(dec_attempt),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw1));
    assert_eq!(replayed.as_deref(), Some("false"));
    let pub1: Value = serde_json::from_slice(&raw1)?;
    let d1 = &pub1["data"];
    assert_eq!(d1["orgId"], f.org.as_str());
    assert_eq!(d1["limitId"], lim.as_str());
    assert_eq!(d1["revisionId"], rev_v1.as_str());
    assert_eq!(d1["revisionNo"], 1);
    assert_eq!(d1["periodMonth"], "2026-12");
    assert_eq!(
        d1["planLimit"],
        json!({"minor":"10000000","currency":"RUB"})
    );
    assert_eq!(d1["policy"], "SIGNAL");
    assert_eq!(d1["executionPolicy"], "BLOCKING_ESCALATE");
    assert_eq!(d1["authorPrincipalId"], cfo_id.as_str());
    assert_eq!(d1["result"], "published");
    assert_eq!(d1["effects"], 1);

    // 5. Idempotent replay with same Idempotency-Key -> byte-for-byte identical response.
    let (status, replayed, raw2) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&dec_body),
        Some(dec_attempt),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw2));
    assert_eq!(replayed.as_deref(), Some("true"));
    assert_eq!(raw1, raw2);

    // 6. Publish Jan v2 with expectedRevisionNo=1 -> 201.
    let jan_attempt = "pub_http_jan_2027_002";
    let jan_body = json!({
        "id": lim,
        "revisionId": rev_v2,
        "operationId": op_v2,
        "directionId": dir,
        "articleId": art,
        "periodMonth": "2027-01",
        "periodStartDay": "2027-01-01",
        "periodEndDay": "2027-01-31",
        "limit": {"minor": "12000000", "currency": "RUB"},
        "policy": "BLOCKING_ESCALATE",
        "executionLimit": {"minor": "12000000", "currency": "RUB"},
        "executionPolicy": "BLOCKING_ESCALATE",
        "basisRef": "Утверждение января v2",
        "expectedRevisionNo": 1,
        "attemptKey": jan_attempt,
        "schemaVersion": 1
    });
    let (status, replayed, raw_jan) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&jan_body),
        Some(jan_attempt),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw_jan));
    assert_eq!(replayed.as_deref(), Some("false"));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw_jan)?["data"]["revisionNo"],
        2
    );

    // 7. Optimistic concurrency conflict: stale expectedRevisionNo=1 under new key -> 409.
    let mut stale_body = jan_body.clone();
    stale_body["revisionId"] = json!(rev_bad);
    stale_body["operationId"] = json!(op_bad);
    stale_body["attemptKey"] = json!("pub_http_stale_003");
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&stale_body),
        Some("pub_http_stale_003"),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.treasury.budget_revision_conflict"
    );

    // 8. Payload mismatch: reusing dec_attempt with modified limit under new Idempotency-Key -> 409.
    let mut mismatch_body = dec_body.clone();
    mismatch_body["limit"] = json!({"minor": "15000000", "currency": "RUB"});
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&mismatch_body),
        Some("pub_http_mismatch_004"),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.idempotency.payload_mismatch"
    );

    // 9. GET /api/v1/treasury/bdds-limits/{limitId}/history returns both revisions + counters.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/bdds-limits/{lim}/history?schemaVersion=1&periodMonth=2026-12"),
        "cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let hist: Value = serde_json::from_slice(&raw)?;
    let hd = &hist["data"];
    assert_eq!(hd["activeRevisionNo"], 2);
    assert_eq!(hd["revisions"].as_array().map(Vec::len), Some(2));
    assert_eq!(hd["revisions"][0]["authorPrincipalId"], cfo_id.as_str());
    assert_eq!(hd["revisions"][0]["periodMonth"], "2026-12");
    assert_eq!(hd["revisions"][1]["periodMonth"], "2027-01");
    assert_eq!(hd["operations"].as_array().map(Vec::len), Some(2));

    // 10. GET /api/v1/treasury/bdds-limits/{limitId}/plan-fact for Dec v1 and unpublished Feb.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/bdds-limits/{lim}/plan-fact?schemaVersion=1&periodMonth=2026-12&revisionNo=1"),
        "cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let pf: Value = serde_json::from_slice(&raw)?;
    assert_eq!(pf["data"]["planStatus"], "published");
    assert_eq!(
        pf["data"]["plan"],
        json!({"minor":"10000000","currency":"RUB"})
    );
    assert_eq!(pf["data"]["selectedRevision"]["revisionNo"], 1);
    assert_eq!(
        pf["data"]["selectedRevision"]["authorPrincipalId"],
        cfo_id.as_str()
    );

    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!(
            "/api/v1/treasury/bdds-limits/{lim}/plan-fact?schemaVersion=1&periodMonth=2027-02"
        ),
        "cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let pf_empty: Value = serde_json::from_slice(&raw)?;
    assert_eq!(pf_empty["data"]["planStatus"], "no_plan");
    assert_eq!(pf_empty["data"]["plan"], Value::Null);

    // 11. Recovery via GET /api/v1/actions/{attemptKey}/result (B46b/Z155 compatibility checks).
    let (status, replayed, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/actions/{jan_attempt}/result?clientVersion=1.0"),
        "cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(replayed.as_deref(), Some("true"));
    let rec: Value = serde_json::from_slice(&raw)?;
    assert_eq!(rec["contractVersion"], "1");
    assert_eq!(rec["orgId"], f.org.as_str());
    assert_eq!(rec["result"], "accepted");
    assert_eq!(rec["effects"], 1);

    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/actions/{jan_attempt}/result?clientVersion=0.9"),
        "cfo",
        None,
        None,
        Some("0.9"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let rec_old: Value = serde_json::from_slice(&raw)?;
    assert_eq!(rec_old["compatibility"]["writeAllowed"], false);
    assert_eq!(rec_old["compatibility"]["readAllowed"], true);

    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/actions/{jan_attempt}/result?clientVersion=0.5"),
        "cfo",
        None,
        None,
        Some("0.5"),
    )
    .await?;
    assert_eq!(status, 426, "{}", String::from_utf8_lossy(&raw));

    // Different actor cannot read the original CFO attempt recovery record.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/actions/{jan_attempt}/result?clientVersion=1.0"),
        "other_cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));

    // 12. Verify persisted revision and operation counts.
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM trs_budget_revision WHERE org_id=?1 AND limit_id=?2",
            [f.org.as_str(), lim.as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM trs_budget_operation_log WHERE org_id=?1 AND limit_id=?2",
            [f.org.as_str(), lim.as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    Ok(())
}

#[tokio::test]
async fn treasury_budget_what_if_z195_read_only_http() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let cfo = persona_session(&f, PersonaId::Cfo)?;
    // PrimaryAccountant has treasury.calendar.read, but lacks report.mgmt.read -> must get 403.
    let reader = persona_session(&f, PersonaId::PrimaryAccountant)?;
    f.state.register_bearer_session("cfo", cfo);
    f.state.register_bearer_session("reader", reader);

    let dir = PrefixedUlid::generate("dir")?;
    let art = PrefixedUlid::generate("art")?;
    let lim = PrefixedUlid::generate("lim")?;
    let rev_v1 = PrefixedUlid::generate("brv")?;
    let op_v1 = PrefixedUlid::generate("bop")?;
    let rev_v2 = PrefixedUlid::generate("brv")?;
    let op_v2 = PrefixedUlid::generate("bop")?;
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(&aifina_schema_gen::budget_version_tables::upgrade_sql(
            false,
        )?)?;
        let org = f.org.as_str();
        db.execute(
            "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',TRUE,'/')",
            [org, dir.as_str()],
        )?;
        db.execute(
            "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'OpEx','opex',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100')",
            [org, art.as_str()],
        )?;
        tx.commit()?;
    }

    // Publish December v1 = 10000000 minor units (Z195 baseline).
    let dec_body = json!({
        "id": lim,
        "revisionId": rev_v1,
        "operationId": op_v1,
        "directionId": dir,
        "articleId": art,
        "periodMonth": "2026-12",
        "periodStartDay": "2026-12-01",
        "periodEndDay": "2026-12-31",
        "limit": {"minor": "10000000", "currency": "RUB"},
        "policy": "SIGNAL",
        "executionLimit": {"minor": "10000000", "currency": "RUB"},
        "executionPolicy": "BLOCKING_ESCALATE",
        "basisRef": "Z195 December v1",
        "expectedRevisionNo": Value::Null,
        "attemptKey": "z195_dec_v1_0001",
        "schemaVersion": 1
    });
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&dec_body),
        Some("z195-pub-dec-v1-0001"),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));

    // Negative: role without report.mgmt.read (BankTreasuryOperator) -> 403.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/bdds-limits/{lim}/what-if?schemaVersion=1&periodMonth=2026-12&revisionNo=1&deltaMinor=2000000"),
        "reader",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));

    // Negative: non-integer deltaMinor -> 422.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/bdds-limits/{lim}/what-if?schemaVersion=1&periodMonth=2026-12&revisionNo=1&deltaMinor=20000.5"),
        "cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&raw));

    // Negative: unpublished period / missing revision -> 404 or 422.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/bdds-limits/{lim}/what-if?schemaVersion=1&periodMonth=2027-01&revisionNo=1&deltaMinor=2000000"),
        "cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert!(
        status == 404 || status == 422,
        "expected 404/422, got {status}: {}",
        String::from_utf8_lossy(&raw)
    );

    // Z195 step 1: calculate variant over Dec v1 (+2000000 -> 12000000, effectsCount=0).
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/bdds-limits/{lim}/what-if?schemaVersion=1&periodMonth=2026-12&revisionNo=1&deltaMinor=2000000"),
        "cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let wi1: Value = serde_json::from_slice(&raw)?;
    let d1 = &wi1["data"];
    assert_eq!(d1["mutated"], false);
    assert_eq!(d1["effectsCount"], 0);
    assert_eq!(d1["baseRevisionNo"], 1);
    assert_eq!(d1["activeRevisionNo"], 1);
    assert_eq!(d1["basePlan"], json!({"minor":"10000000","currency":"RUB"}));
    assert_eq!(d1["delta"], json!({"minor":"2000000","currency":"RUB"}));
    assert_eq!(
        d1["variantPlan"],
        json!({"minor":"12000000","currency":"RUB"})
    );
    assert_eq!(
        d1["diffFromBase"],
        json!({"minor":"2000000","currency":"RUB"})
    );

    // Verify DB unchanged after first what-if call.
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM trs_budget_revision WHERE org_id=?1 AND limit_id=?2",
                [f.org.as_str(), lim.as_str()],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM trs_budget_operation_log WHERE org_id=?1 AND limit_id=?2",
                [f.org.as_str(), lim.as_str()],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
    }

    // Z195 step 2: publish January v2 = 12000000 (matches variant sum!).
    let jan_body = json!({
        "id": lim,
        "revisionId": rev_v2,
        "operationId": op_v2,
        "directionId": dir,
        "articleId": art,
        "periodMonth": "2027-01",
        "periodStartDay": "2027-01-01",
        "periodEndDay": "2027-01-31",
        "limit": {"minor": "12000000", "currency": "RUB"},
        "policy": "SIGNAL",
        "executionLimit": {"minor": "12000000", "currency": "RUB"},
        "executionPolicy": "BLOCKING_ESCALATE",
        "basisRef": "Z195 January v2",
        "expectedRevisionNo": 1,
        "attemptKey": "z195_jan_v2_0002",
        "schemaVersion": 1
    });
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "POST",
        "/api/v1/treasury/bdds-limits/publish",
        "cfo",
        Some(&jan_body),
        Some("z195-pub-jan-v2-0002"),
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));

    // Z195 step 3: reopen variant over Dec v1 -> base stays v1 (10000000), variant 12000000, diff +2000000, activeRevisionNo is 2, 0 new rows.
    let (status, _, raw) = bearer_call_with_version(
        &f.app,
        "GET",
        &format!("/api/v1/treasury/bdds-limits/{lim}/what-if?schemaVersion=1&periodMonth=2026-12&revisionNo=1&deltaMinor=2000000"),
        "cfo",
        None,
        None,
        Some("1.0"),
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let wi2: Value = serde_json::from_slice(&raw)?;
    let d2 = &wi2["data"];
    assert_eq!(d2["mutated"], false);
    assert_eq!(d2["effectsCount"], 0);
    assert_eq!(d2["baseRevisionNo"], 1);
    assert_eq!(d2["activeRevisionNo"], 2);
    assert_eq!(d2["basePlan"], json!({"minor":"10000000","currency":"RUB"}));
    assert_eq!(
        d2["variantPlan"],
        json!({"minor":"12000000","currency":"RUB"})
    );
    assert_eq!(
        d2["diffFromBase"],
        json!({"minor":"2000000","currency":"RUB"})
    );

    // Final DB count check: still exactly 2 revisions and 2 operation log rows (Dec v1 + Jan v2), reserves 0.
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM trs_budget_revision WHERE org_id=?1 AND limit_id=?2",
            [f.org.as_str(), lim.as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM trs_budget_operation_log WHERE org_id=?1 AND limit_id=?2",
            [f.org.as_str(), lim.as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM trs_payment_request WHERE org_id=?1 AND limit_id=?2",
            [f.org.as_str(), lim.as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT active_revision_no, request_reserved_minor, execution_reserved_minor, executed_minor FROM trs_budget_counter WHERE org_id=?1 AND id=?2",
            [f.org.as_str(), lim.as_str()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
        )?,
        (2, 0, 0, 0)
    );
    assert_eq!(
        d2["reservesSnapshot"]["requestReserved"],
        json!({"minor":"0","currency":"RUB"})
    );
    assert_eq!(
        d2["reservesSnapshot"]["executed"],
        json!({"minor":"0","currency":"RUB"})
    );
    Ok(())
}
