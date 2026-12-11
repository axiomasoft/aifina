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
