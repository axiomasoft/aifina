//! PG 19 EFS-1 bound `HumanActorProof` + `EgressPort`, NPD receipt verification + payout,
//! and restricted-direction payroll summary isolation checks.

use aifina_config_payroll::application::egress_verify::issue_efs1_step_up_proof;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_store_pg::{PgCommandBus, PgPool, PgSemanticQuery};
use aifina_testkit::document_scenario::Call;
use aifina_testkit::month_close_fixtures::{rub_json, valid_inn12, valid_snils};
use aifina_testkit::month_close_scenario::MonthCloseScenario;
use serde_json::{Value, json};

pub(super) async fn exercise_pg_egress_and_direction_summary(
    hosts: (&PgPool, &PgCommandBus, &PgSemanticQuery),
    owner: &TenantCtx,
    scenario: &MonthCloseScenario,
    host_secret: &[u8; 32],
    mut run_cmd: impl AsyncFnMut(&PgCommandBus, &TenantCtx, Call) -> Result<(String, bool), String>,
    mut run_qry: impl AsyncFnMut(&PgSemanticQuery, &TenantCtx, &str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let (admin, bus, reads) = hosts;
    let keys = HrVaultKeys::derive_from_host_secret(host_secret);
    let efs_id = PrefixedUlid::parse(&scenario.first_efs1_id).map_err(|e| e.to_string())?;
    let proof = issue_efs1_step_up_proof(
        &keys,
        owner,
        &efs_id,
        "sfr-pg-001",
        jiff::Timestamp::now().as_second() - 2,
        300,
    )
    .map_err(|e| e.detail)?;
    run_cmd(
        bus,
        owner,
        Call::new(
            "hr.efs1.submit_signed",
            "pg-efs1-ok",
            json!({"efs1Id": scenario.first_efs1_id, "xmlVaulterRef": "sfr-pg-001", "humanActorProof": proof}),
        ),
    )
    .await?;
    run_cmd(
        bus,
        owner,
        Call::new(
            "hr.order.hire",
            "pg-hire-npd",
            json!({
                "signedEventId": "ORD-PG-NPD",
                "snilsRaw": valid_snils(987_654_321),
                "innRaw": valid_inn12([7, 7, 0, 7, 0, 8, 3, 8, 9, 3]),
                "fullNamePii": "Npd Contractor",
                "directionId": scenario.direction_id,
                "employmentKind": "NPD_SELF_EMPLOYED",
                "fteFractionBps": 0,
                "hiredOn": "2026-04-01"
            }),
        ),
    )
    .await?;
    let p_list = run_qry(reads, owner, "hr.person.read", json!({})).await?;
    let npd_pid = p_list["persons"]
        .as_array()
        .and_then(|a| a.last())
        .and_then(|p| p["id"].as_str())
        .ok_or("missing npd pid")?
        .to_owned();
    let e_list = run_qry(
        reads,
        owner,
        "hr.employment.list",
        json!({"personId": npd_pid}),
    )
    .await?;
    let npd_eid = e_list["employments"][0]["id"]
        .as_str()
        .ok_or("missing npd eid")?
        .to_owned();
    let _ = run_cmd(
        bus,
        owner,
        Call::new(
            "payroll.npd.confirm_receipt",
            "pg-npd-conf",
            json!({"personId": npd_pid, "receiptUuid": "fns-pg-99", "expectedIssuedOn": "2026-04-10", "expectedAmount": rub_json(50_000)}),
        ),
    )
    .await?;
    let conf_id: String = sqlx::query_scalar(
        "SELECT substring(key from 'payroll\\.npd_confirmation\\.(.*)') FROM public.org_setting WHERE org_id=$1 AND key LIKE 'payroll.npd_confirmation.%' LIMIT 1",
    )
    .bind(owner.org_id.as_str())
    .fetch_one(admin)
    .await
    .map_err(|e| e.to_string())?;
    run_cmd(
        bus,
        owner,
        Call::new(
            "payroll.run.post",
            "pg-npd-pay",
            json!({
                "personId": npd_pid, "employmentId": npd_eid,
                "inPeriodMonth": "2026-04", "forPeriodMonth": "2026-04",
                "forStartDate": "2026-04-01", "forEndDate": "2026-04-30",
                "kind": "NPD_SELF_EMPLOYED_PAYOUT", "currency": "RUB", "costAccountCode": "26",
                "flatGross": rub_json(50_000), "npdConfirmationId": conf_id, "articleId": scenario.article_id,
                "partyId": scenario.party_id, "contractId": scenario.contract_id
            }),
        ),
    )
    .await?;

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
    Ok(())
}
