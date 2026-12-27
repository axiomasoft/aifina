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
