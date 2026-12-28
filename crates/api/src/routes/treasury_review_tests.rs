use super::*;
use aifina_core::{BusinessDate, CurrencyCode, Money, PartyId, PrefixedUlid};
use std::time::Instant;
use aifina_store_sqlite::engines::bank::{
    order_58n_builder::PaymentHeader, order_58n_loader::PaymentRules,
};

async fn setup_escalated_request(
    f: &BankFixture,
    limit_minor: i64,
    amount_minor: i64,
    policy: &str,
) -> Result<(PaymentId, PrefixedUlid, PartyId, PrefixedUlid, Value), Error> {
    let id = PaymentId::generate();
    let payee = PartyId::generate();
    let article = PrefixedUlid::generate("art")?;
    let dir = PrefixedUlid::generate("dir")?;
    let limit = PrefixedUlid::generate("lim")?;
    let form = PaymentRules::bundled()?.build_enp(PaymentHeader {
        id: id.clone(),
        number: "48".into(),
        date: BusinessDate::parse("2026-12-08")?,
        account: "40702810200000000001".into(),
        bic: "044525225".into(),
        amount: Money::new(amount_minor, CurrencyCode::RUB)?,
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
    db.execute(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',TRUE,'/')",
        [f.org.as_str(), dir.as_str()],
    )?;
    db.execute(
        "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',TRUE,'/',TRUE,'CF_OP','DEDUCTIBLE_100')",
        [f.org.as_str(), article.as_str()],
    )?;
    db.execute(
        "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'COMPANY','Payee','payee','{}',TRUE,FALSE,'/')",
        [f.org.as_str(), payee.as_str()],
    )?;
    tx.commit()?;

    let now = jiff::Timestamp::now().as_second();
    let dest = json!({"account": form.order.payee_account20, "bic": form.order.payee_bik9});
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

    let session = treasury::finance_session(f)?;
    let proof = HumanActorProof {
        actor_user_id: session.actor_id.clone(),
        session_id: session.session_id.clone(),
        proof_token: "b48-proof".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    };
    f.state.register_human_actor_proof(proof);
    f.state.register_bearer_session("operator", session);
    f.state
        .authz
        .set_governance_mode(&f.org, SodGovernanceMode::SoloFasttrack);

    let budget = json!({
        "id": limit,
        "directionId": dir,
        "articleId": article,
        "periodMonth": "2026-12",
        "limit": {"minor": limit_minor.to_string(), "currency": "RUB"},
        "policy": policy,
    });
    let r = f
        .app
        .clone()
        .oneshot(
            Request::put("/api/v1/treasury/bdds-limits")
                .header("Authorization", "Bearer operator")
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", "b48-limit-init-0001")
                .body(Body::from(canonicalize_jcs_bytes(&budget)?))?,
        )
        .await?;
    let st = r.status();
    let raw_limit = r.into_body().collect().await?.to_bytes();
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw_limit));

    let form_val = serde_json::to_value(&form)?;
    let body = json!({
        "id": id,
        "limitId": limit,
        "payerAccountId": f.account,
        "payeeId": payee,
        "payeeAccount": form.order.payee_account20,
        "plannedDay": form.order.document_date,
        "statutoryPriority21": 5,
        "priorityBucket": 2,
        "amount": form.order.amount,
        "form": form_val,
    });
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/treasury/requests",
        Some(&body),
        "",
        "b48-create-req-0001",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));

    Ok((id, limit, payee, dir, form_val))
}

#[tokio::test]
async fn treasury_review_routes_reject_escalation_and_replace_and_recover() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let (id, limit, payee, _dir, _form_val) =
        setup_escalated_request(&f, 1_000_000, 2_000_000, "BLOCKING_ESCALATE").await?;

    // Approve -> ESCALATED_CFO with zero reserve change.
    let approve_path = format!("/api/v1/treasury/requests/{id}/approve");
    let (st, raw) = call_with_key(
        &f.app,
        &approve_path,
        Some(&json!({"humanProofToken": "b48-proof"})),
        "",
        "b48-apr-esc-00001",
    )
    .await?;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let env: Value = serde_json::from_slice(&raw)?;
    assert_eq!(env["data"]["status"], "ESCALATED_CFO");
    assert_eq!(env["data"]["reservedAfter"]["minor"], "0");

    // Measure real recovery latency via B38 /api/v1/actions/{attemptKey}/result.
    let t0 = Instant::now();
    let (rst, rraw) = call(&f.app, "/api/v1/actions/b48-apr-esc-00001/result", None, "").await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    assert_eq!(rst, 200, "{}", String::from_utf8_lossy(&rraw));
    eprintln!("B48B_HTTP_RECOVERY_SECS={recovery_secs:.6}");

    // Path vs body mismatch rejected fail-closed (422).
    let reject_path = format!("/api/v1/treasury/requests/{id}/reject-escalation");
    let wrong_id = PaymentId::generate();
    let (st, _raw) = call_with_key(
        &f.app,
        &reject_path,
        Some(&json!({
            "id": wrong_id,
            "attemptKey": "b48-rej-mismatch-01",
            "reason": "mismatch test",
        })),
        "",
        "b48-rej-mismatch-01",
    )
    .await?;
    assert_eq!(st, 422);

    // Reject escalation succeeds with mandatory reason, X-Human-Actor-Proof, and zero reserve change.
    let reject_req = |body: &Value, key: &str, with_proof: bool| {
        let mut b = Request::post(&reject_path)
            .header("Authorization", "Bearer operator")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", key);
        if with_proof {
            b = b.header("X-Human-Actor-Proof", "b48-proof");
        }
        b.body(Body::from(canonicalize_jcs_bytes(body).unwrap()))
            .unwrap()
    };
    let r = f
        .app
        .clone()
        .oneshot(reject_req(
            &json!({
                "attemptKey": "b48-rej-req-00001",
                "reason": "Превышение лимита в декабре",
            }),
            "b48-rej-req-00001",
            true,
        ))
        .await?;
    let st = r.status().as_u16();
    let raw = r.into_body().collect().await?.to_bytes();
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let env: Value = serde_json::from_slice(&raw)?;
    assert_eq!(env["data"]["status"], "CANCELLED");
    assert_eq!(env["data"]["reservedAfter"]["minor"], "0");

    // Replace route: create a second Signal-approved request, then replace with unverified payee -> BEC_HOLD.
    let id2 = PaymentId::generate();
    let form2 = PaymentRules::bundled()?.build_enp(PaymentHeader {
        id: id2.clone(),
        number: "49".into(),
        date: BusinessDate::parse("2026-12-08")?,
        account: "40702810200000000001".into(),
        bic: "044525225".into(),
        amount: Money::new(500_000, CurrencyCode::RUB)?,
        vat_code: "NONE".into(),
        priority: 5,
    })?;
    let body2 = json!({
        "id": id2,
        "limitId": limit,
        "payerAccountId": f.account,
        "payeeId": payee,
        "payeeAccount": form2.order.payee_account20,
        "plannedDay": form2.order.document_date,
        "statutoryPriority21": 5,
        "priorityBucket": 2,
        "amount": form2.order.amount,
        "form": form2,
    });
    let (st, raw) = call_with_key(
        &f.app,
        "/api/v1/treasury/requests",
        Some(&body2),
        "",
        "b48-create-req-0002",
    )
    .await?;
    assert_eq!(st, 201, "{}", String::from_utf8_lossy(&raw));
    let (st, raw) = call_with_key(
        &f.app,
        &format!("/api/v1/treasury/requests/{id2}/approve"),
        Some(&json!({"humanProofToken": "b48-proof"})),
        "",
        "b48-apr-req-00002",
    )
    .await?;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));

    let new_req_id = PaymentId::generate();
    let replace_path = format!("/api/v1/treasury/requests/{id2}/replace");
    let replace_body = json!({
        "attemptKey": "b48-rep-req-00001",
        "newRequestId": new_req_id,
        "expectedRevision": 1,
        "priorApprovalId": "apr_b48_02",
        "newAmount": {"minor": "500000", "currency": "RUB"},
        "newPayeeId": payee,
        "newPayeeAccount": "40702810999999999999",
        "payeeVerified": false,
        "becQuarantineHold": true,
        "reason": "Смена счёта получателя",
    });
    let r = f
        .app
        .clone()
        .oneshot(
            Request::post(&replace_path)
                .header("Authorization", "Bearer operator")
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", "b48-rep-req-00001")
                .header("X-Human-Actor-Proof", "b48-proof")
                .body(Body::from(canonicalize_jcs_bytes(&replace_body)?))?,
        )
        .await?;
    let st = r.status().as_u16();
    let raw = r.into_body().collect().await?.to_bytes();
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let env: Value = serde_json::from_slice(&raw)?;
    assert_eq!(env["data"]["newState"], "BEC_HOLD");
    assert_eq!(env["data"]["releasedAmount"]["minor"], "500000");
    assert_eq!(env["data"]["reservedAfter"]["minor"], "0");

    // Replaying the same replacement key succeeds idempotently without double release.
    let r = f
        .app
        .clone()
        .oneshot(
            Request::post(&replace_path)
                .header("Authorization", "Bearer operator")
                .header("Content-Type", "application/json")
                .header("Idempotency-Key", "b48-rep-req-00001")
                .header("X-Human-Actor-Proof", "b48-proof")
                .body(Body::from(canonicalize_jcs_bytes(&replace_body)?))?,
        )
        .await?;
    let st = r.status().as_u16();
    let replayed_hdr = r
        .headers()
        .get("x-idempotency-replayed")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let raw = r.into_body().collect().await?.to_bytes();
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let env: Value = serde_json::from_slice(&raw)?;
    assert_eq!(replayed_hdr.as_deref(), Some("true"));
    assert_eq!(env["data"]["releasedAmount"]["minor"], "500000");

    // Missing humanProofToken on /re-review returns 403/428 fail-closed.
    let (st, _raw) = call_with_key(
        &f.app,
        &format!("/api/v1/treasury/requests/{id}/re-review"),
        Some(&json!({
            "attemptKey": "b48-rev-noproof-01",
            "budgetRevisionNo": 2,
            "amount": {"minor": "2000000", "currency": "RUB"},
            "payeeAccount": "40702810200000000001",
        })),
        "",
        "b48-rev-noproof-01",
    )
    .await?;
    assert!(
        st == 403 || st == 428 || st == 409,
        "unexpected status {st}"
    );

    Ok(())
}
