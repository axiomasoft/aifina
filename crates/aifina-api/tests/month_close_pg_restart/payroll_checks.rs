//! PG 19 EFS-1 bound `HumanActorProof` + `EgressPort`, NPD receipt verification + payout,
//! and restricted-direction payroll summary isolation checks.

use aifina_config_payroll::application::egress_verify::issue_efs1_step_up_proof;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_store_pg::PgSemanticQuery;
use aifina_testkit::document_scenario::Call;
use aifina_testkit::month_close_fixtures::{rub_json, valid_snils};
use aifina_testkit::month_close_scenario::MonthCloseScenario;
use serde_json::{Value, json};

pub(super) async fn exercise_pg_egress_and_direction_summary(
    hosts: (&crate::pg_session::SessionBus, &PgSemanticQuery),
    owner: &TenantCtx,
    scenario: &MonthCloseScenario,
    host_secret: &[u8; 32],
    run_cmd: impl AsyncFn(
        &crate::pg_session::SessionBus,
        &TenantCtx,
        Call,
    ) -> Result<(String, bool), String>,
    run_qry: impl AsyncFn(&PgSemanticQuery, &TenantCtx, &str, Value) -> Result<Value, String>,
) -> Result<Call, String> {
    let (bus, reads) = hosts;
    let keys = HrVaultKeys::derive_from_host_secret(host_secret);
    let mut payroll_user = owner.clone();
    payroll_user.active_role_id = "hr_payroll".into();
    let efs_id = PrefixedUlid::parse(&scenario.first_efs1_id).map_err(|e| e.to_string())?;
    let proof = issue_efs1_step_up_proof(
        &keys,
        &payroll_user,
        &efs_id,
        "sfr-vault-001",
        jiff::Timestamp::now().as_second() - 2,
        300,
    )
    .map_err(|e| e.detail)?;
    let denied = run_cmd(bus,owner,Call::new("hr.efs1.submit_signed","payroll-wrong-persona",json!({
        "efs1Id":scenario.first_efs1_id,"xmlVaulterRef":"sfr-vault-001","humanActorProof":proof
    }))).await.err().ok_or("owner without HR ability submitted EFS-1")?;
    assert!(denied.contains("access_denied"), "{denied}");
    let confirmed = aifina_testkit::payroll_egress::exercise(
        scenario,
        serde_json::to_value(proof).map_err(|e| e.to_string())?,
        async |call| run_cmd(bus, &payroll_user, call).await,
        async |key, value| run_qry(reads, &payroll_user, key, value).await,
    )
    .await?;

    let denied = run_cmd(bus, owner, confirmed.clone())
        .await
        .err()
        .ok_or("revoked payroll role replayed a completed NPD receipt")?;
    assert!(
        denied.contains("403 aifina.authz.access_denied"),
        "{denied}"
    );

    // Restricted-direction payroll summary isolation (two departments with k=3 independently publishable totals).
    let (dir_a, dir_b) = (
        PrefixedUlid::generate("dir")
            .map_err(|e| e.to_string())?
            .to_string(),
        PrefixedUlid::generate("dir")
            .map_err(|e| e.to_string())?
            .to_string(),
    );
    for (tag, did, name) in [("pg-dir-a", &dir_a, "DeptA"), ("pg-dir-b", &dir_b, "DeptB")] {
        run_cmd(
            bus,
            owner,
            Call::new(
                "org.direction.create",
                tag,
                json!({"id": did, "name": name}),
            ),
        )
        .await?;
    }
    for (di, did) in [&dir_a, &dir_b].into_iter().enumerate() {
        for pi in 0..3u32 {
            let snils = valid_snils(200_100_200 + (di as u32) * 10_000 + pi);
            run_cmd(
                bus,
                owner,
                Call::new(
                    "hr.order.hire",
                    &format!("pg-d{di}-h{pi}"),
                    json!({
                        "signedEventId": format!("ORD-PG-D{di}-{pi}"), "snilsRaw": snils,
                        "fullNamePii": format!("Emp {di}-{pi}"), "directionId": did,
                        "employmentKind": "PRIMARY_TD", "fteFractionBps": 10000, "hiredOn": "2026-04-01"
                    }),
                ),
            )
            .await?;
            let emps = run_qry(reads, owner, "hr.employment.list", json!({})).await?;
            let last_e = emps["employments"]
                .as_array()
                .and_then(|a| a.last())
                .ok_or("missing dept emp")?;
            let (pid, eid) = (
                last_e["personId"].as_str().ok_or("pid")?,
                last_e["id"].as_str().ok_or("eid")?,
            );
            run_cmd(
                bus,
                owner,
                Call::new(
                    "payroll.run.post",
                    &format!("pg-d{di}-p{pi}"),
                    json!({
                        "personId": pid, "employmentId": eid,
                        "inPeriodMonth": "2026-04", "forPeriodMonth": "2026-04",
                        "forStartDate": "2026-04-01", "forEndDate": "2026-04-30",
                        "kind": "ONE_TIME_BONUS", "currency": "RUB", "costAccountCode": "20.01",
                        "flatGross": rub_json(100_000), "articleId": scenario.article_id
                    }),
                ),
            )
            .await?;
        }
    }

    // Non-sensitive reader is blocked by PG FORCE RLS on pay_calc_register (0 buckets) & 403 on register;
    // direction-restricted reader (`dir_a`, `read_sensitive = true`) sees ONLY `dir_a` (`dir_b` hidden).
    let mut no_sens = owner.clone();
    no_sens.visible_direction_ids = dir_a.clone();
    no_sens.read_sensitive = false;
    assert!(
        run_qry(
            reads,
            &no_sens,
            "payroll.register.read",
            json!({"inPeriodMonth": "2026-04"})
        )
        .await
        .is_err()
    );
    let sum_ns = run_qry(
        reads,
        &no_sens,
        "payroll.summary.read",
        json!({"inPeriodMonth": "2026-04"}),
    )
    .await?;
    assert_eq!(sum_ns["buckets"].as_array().map(Vec::len), Some(0));

    let mut restricted = owner.clone();
    restricted.visible_direction_ids = dir_a.clone();
    restricted.read_sensitive = true;
    let sum_res = run_qry(
        reads,
        &restricted,
        "payroll.summary.read",
        json!({"inPeriodMonth": "2026-04"}),
    )
    .await?;
    let bkts = sum_res["buckets"]
        .as_array()
        .ok_or("missing restricted buckets")?;
    assert_eq!(bkts.len(), 1);
    assert_eq!(bkts[0]["directionId"], json!(dir_a));
    assert_eq!(bkts[0]["totalGross"], rub_json(300_000));
    Ok(confirmed)
}

/// Exercise the HTTP lease on the same command accepted by the standalone PG bus.
pub(super) async fn exercise_http_payroll(
    app: &axum::Router,
    pool: &aifina_store_pg::PgPool,
    bus: &crate::pg_session::SessionBus,
    owner: &TenantCtx,
    mut confirmation: Call,
    journal: &aifina_testkit::payroll_egress::ReceiptJournal,
) -> Result<(), String> {
    use aifina_store_pg::{TenantPrologueCtx, begin_write_tx, claim_idempotency_lease_pg19};
    use axum::http::StatusCode;
    let mut hr = owner.clone();
    hr.active_role_id = "hr_payroll".into();
    let prologue =
        TenantPrologueCtx::from_verified_tenant_ctx(&hr, 1, false).map_err(|e| e.to_string())?;
    let mut tx = begin_write_tx(pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    confirmation.idempotency = "npd-http-active-lease".into();
    confirmation.body["receiptUuid"] = json!("fns-npd-http-43");
    claim_idempotency_lease_pg19(
        tx.conn(),
        hr.org_id.as_str(),
        confirmation.key,
        &confirmation.idempotency,
        &"a".repeat(64),
        jiff::Timestamp::now().as_second(),
        30,
    )
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    let prior = journal.npd_calls();
    let conflict = super::command(bus, &hr, confirmation.clone())
        .await
        .err()
        .ok_or("direct command used an active HTTP lease")?;
    assert!(conflict.contains("409"), "{conflict}");
    assert_eq!(journal.npd_calls(), prior);

    let path = "/api/v1/metadata/commands/payroll.npd.confirm_receipt";
    let key = "npd-http-payroll-confirmation";
    confirmation.body["humanProofToken"] = json!("payroll-webauthn");
    let (fresh, replayed, body) =
        super::http_post_as(app, "payroll-session", path, key, &confirmation.body).await?;
    assert_eq!(
        fresh,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let receipt: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    assert!(
        receipt["data"]["confirmationId"]
            .as_str()
            .is_some_and(|s| s.starts_with("npc_")),
        "{receipt}"
    );
    assert!(!replayed);
    let (status, replayed, _) =
        super::http_post_as(app, "payroll-session", path, key, &confirmation.body).await?;
    assert_eq!(status, StatusCode::CREATED);
    assert!(replayed);
    for route in [
        path,
        "/api/v1/metadata/commands/payroll%2Enpd.confirm_receipt",
    ] {
        let (status, replayed, body) =
            super::http_post_as(app, "owner-session", route, key, &confirmation.body).await?;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{}",
            String::from_utf8_lossy(&body)
        );
        assert!(!replayed);
    }
    assert_eq!(journal.npd_calls(), prior + 1);
    Ok(())
}
