//! Real SQLite 3.54 STRICT end-to-end dispatch proof for B39b (`PLAN_FACT` via `storage::query`).
//! Derives confirmed expenditure, snapshot ID, evidence refs, and reconciliation completeness
//! directly from `trs_payment_request`, `bnk_statement_tx`, and B28-assessed `bnk_daily_balance`.
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid, SessionId,
    TenantCtx, WireMoney,
};
use rusqlite::{Connection, TransactionBehavior, params};
use aifina_schema_gen::budget_version_tables;
use serde_json::{Value, json};
use std::time::Instant;
use aifina_store_sqlite::adapters::tax;
use aifina_treasury::adapters::sql::treasury_requests::{PLAN_FACT, PUBLISH, org_local_date_and_month};
use aifina_treasury::reconciler::{DailyBalanceReconciler, DayAssessmentInput, ReconciliationStatus};

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const TENANT: &str = "ten_01J00000000000000000000001";

fn make_ctx(org: &OrgId, role: &str, scope: &str, policy_epoch: u64) -> Result<TenantCtx, Err> {
    Ok(serde_json::from_value(json!({
        "tenantId": TENANT,
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, 1),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": role,
        "policyEpoch": policy_epoch,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": scope,
        "readSensitive": true
    }))?)
}

fn money(minor: i64) -> Value {
    json!({"minor": minor.to_string(), "currency": CurrencyCode::RUB.as_str()})
}

#[test]
fn sqlite_strict_plan_fact_reads_db_evidence_and_b28_reconciliation() -> TestResult {
    let t0 = Instant::now();
    // 2026-12-31T20:59:59Z in UTC+3 (+180m) == 2026-12-31 23:59:59 local
    // 2026-12-31T21:30:00Z in UTC+3 (+180m) == 2027-01-01 00:30:00 local
    let before_midnight_ms: i64 = 1_798_750_799_000;
    let after_midnight_ms: i64 = 1_798_752_600_000;
    assert_eq!(
        org_local_date_and_month(before_midnight_ms, 180)?,
        ("2026-12-31".into(), "2026-12".into())
    );
    assert_eq!(
        org_local_date_and_month(after_midnight_ms, 180)?,
        ("2027-01-01".into(), "2027-01".into())
    );

    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let dir_1 = PrefixedUlid::from_parts("dir", 1, 0, 1)?;
    let art_1 = PrefixedUlid::from_parts("art", 1, 0, 1)?;
    let lim_1 = PrefixedUlid::from_parts("lim", 1, 0, 1)?;
    let lim_zero = PrefixedUlid::from_parts("lim", 1, 0, 2)?;
    let brv_1 = PrefixedUlid::from_parts("brv", 1, 0, 1)?;
    let brv_2 = PrefixedUlid::from_parts("brv", 1, 0, 2)?;
    let brv_3 = PrefixedUlid::from_parts("brv", 1, 0, 3)?;
    let bop_1 = PrefixedUlid::from_parts("bop", 1, 0, 1)?;
    let bop_2 = PrefixedUlid::from_parts("bop", 1, 0, 2)?;
    let bop_3 = PrefixedUlid::from_parts("bop", 1, 0, 3)?;
    let con_1 = PrefixedUlid::from_parts("con", 1, 0, 1)?;
    let acc_1 = PrefixedUlid::from_parts("acc", 1, 0, 1)?;
    let acc_2 = PrefixedUlid::from_parts("acc", 1, 0, 2)?;
    let pty_1 = PrefixedUlid::from_parts("pty", 1, 0, 1)?;
    let imp_1 = PrefixedUlid::from_parts("imp", 1, 0, 1)?;
    let pay_1 = PrefixedUlid::from_parts("pay", 1, 0, 1)?;
    let tx_1 = PrefixedUlid::from_parts("btx", 1, 0, 1)?;
    let tx_2 = PrefixedUlid::from_parts("btx", 1, 0, 2)?;
    let bdb_dec = PrefixedUlid::from_parts("bdb", 1, 0, 1)?;
    let bdb_zero = PrefixedUlid::from_parts("bdb", 1, 0, 2)?;
    let bdb_gap = PrefixedUlid::from_parts("bdb", 1, 0, 3)?;

    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    tx.execute_batch(&budget_version_tables::upgrade_sql(false)?)?;
    for org in [&org_a, &org_b] {
        tx.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![org.as_str(), TENANT],
        )?;
    }
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',1,'/')",
        params![org_a.as_str(), dir_1.as_str()],
    )?;
    tx.execute(
        "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',1,'/',0,'CF_OP','DEDUCTIBLE_100')",
        params![org_a.as_str(), art_1.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
        params![org_a.as_str(), con_1.as_str()],
    )?;
    for (acc, num) in [
        (&acc_1, "40702810000000000001"),
        (&acc_2, "40702810000000000002"),
    ] {
        tx.execute(
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
            params![org_a.as_str(), acc.as_str(), con_1.as_str(), num],
        )?;
    }
    tx.execute(
        "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'LEGAL_ENTITY','Supplier','supplier','{}',1,0,'/')",
        params![org_a.as_str(), pty_1.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,'2026-12-01','2026-12-31')",
        params![org_a.as_str(), imp_1.as_str(), acc_1.as_str(), "a".repeat(64)],
    )?;
    for (tx_id, amount, fp_ch) in [(&tx_1, 4_000_000_i64, 'b'), (&tx_2, 2_000_000_i64, 'c')] {
        tx.execute(
            "INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose) VALUES(?1,?2,?3,?4,'2026-12-31',?5,'RUB',0,?2,0,?6,1,?2,'POSTED_SETTLED','Supplier','7700000000','Rent settlement')",
            params![
                org_a.as_str(),
                tx_id.as_str(),
                acc_1.as_str(),
                imp_1.as_str(),
                amount,
                fp_ch.to_string().repeat(64)
            ],
        )?;
    }
    // Validate December daily balance via B28 DailyBalanceReconciler::assess_day before persisting.
    let rub = |n| WireMoney::new(n, CurrencyCode::RUB);
    let dec_day = BusinessDate::parse("2026-12-31")?;
    let report = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: dec_day,
        pair: Some([rub(10_000_000), rub(4_000_000)]),
        inflow: rub(0),
        outflow: rub(6_000_000),
        gl_closing: rub(4_000_000),
        day_complete: true,
        previous_confirmed: None,
        source_version: 1,
    })?;
    assert_eq!(report.status, ReconciliationStatus::Reconciled);
    assert!(report.confident_forecast_allowed);

    tx.execute(
        "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status) VALUES(?1,?2,?3,'2026-12-31','RUB',10000000,0,6000000,4000000,4000000,0,0,'RECONCILED')",
        params![org_a.as_str(), bdb_dec.as_str(), acc_1.as_str()],
    )?;
    // Reconciled zero-expense day in 2027-02 for acc_2.
    tx.execute(
        "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status) VALUES(?1,?2,?3,'2027-02-28','RUB',5000000,0,0,5000000,5000000,0,0,'RECONCILED')",
        params![org_a.as_str(), bdb_zero.as_str(), acc_2.as_str()],
    )?;
    tx.commit()?;

    let ctx_a = make_ctx(&org_a, "standalone_owner", "*", 7)?;
    let ctx_b = make_ctx(&org_b, "standalone_owner", "*", 7)?;

    // Publish Dec v1 (10M) and Jan v2 (12M) on lim_1, plus Feb v1 (10M) on lim_zero.
    let publish = |conn: &mut Connection, payload: Value, idem: &str, ts: i64| -> Result<(), Err> {
        let pctx = make_ctx(&org_a, "standalone_owner", "*", 7)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _ = tax::command(&tx, &pctx, PUBLISH, &payload, idem, ts)?;
        tx.commit()?;
        Ok(())
    };
    publish(
        &mut conn,
        json!({
            "id": lim_1, "revisionId": brv_1, "operationId": bop_1,
            "directionId": dir_1, "articleId": art_1,
            "periodMonth": "2026-12", "periodStartDay": "2026-12-01", "periodEndDay": "2027-01-01",
            "limit": money(10_000_000), "policy": "SIGNAL", "basisRef": "dec-plan-v1",
            "expectedRevisionNo": null, "attemptKey": "pf-dec-v1", "schemaVersion": 1
        }),
        "idem-pf-dec-v1",
        before_midnight_ms,
    )?;
    publish(
        &mut conn,
        json!({
            "id": lim_1, "revisionId": brv_2, "operationId": bop_2,
            "directionId": dir_1, "articleId": art_1,
            "periodMonth": "2027-01", "periodStartDay": "2027-01-01", "periodEndDay": "2027-02-01",
            "limit": money(12_000_000), "policy": "BLOCKING_ESCALATE",
            "executionLimit": money(8_000_000), "executionPolicy": "BLOCKING_ESCALATE",
            "basisRef": "jan-plan-v2", "expectedRevisionNo": 1,
            "attemptKey": "pf-jan-v2", "schemaVersion": 1
        }),
        "idem-pf-jan-v2",
        after_midnight_ms,
    )?;
    publish(
        &mut conn,
        json!({
            "id": lim_zero, "revisionId": brv_3, "operationId": bop_3,
            "directionId": dir_1, "articleId": art_1,
            "periodMonth": "2027-02", "periodStartDay": "2027-02-01", "periodEndDay": "2027-03-01",
            "limit": money(10_000_000), "policy": "SIGNAL", "basisRef": "feb-zero-v1",
            "expectedRevisionNo": null, "attemptKey": "pf-feb-v1", "schemaVersion": 1
        }),
        "idem-pf-feb-v1",
        after_midnight_ms,
    )?;

    // Link settled payment request (6M = 4M + 2M) to lim_1 and acc_1.
    let settled_jcs = json!({
        tx_1.as_str(): money(4_000_000),
        tx_2.as_str(): money(2_000_000),
    })
    .to_string();
    conn.execute(
        "INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold) VALUES(?1,?2,?3,?4,?5,?6,'40702810000000000099','RUB','2026-12-31',5,1,6000000,?7,6000000,'PAID',0)",
        params![
            org_a.as_str(),
            pay_1.as_str(),
            lim_1.as_str(),
            acc_1.as_str(),
            pty_1.as_str(),
            ActorId::from_parts(1, 0, 1).as_str(),
            settled_jcs
        ],
    )?;

    // 1. B39B-01 + B39B-02: PLAN_FACT via tax::query -> storage::query WITHOUT any client fact fields.
    let dec = tax::query(
        &conn,
        &ctx_a,
        PLAN_FACT,
        &json!({
            "limitId": lim_1,
            "schemaVersion": 1,
            "asOfEpochMs": before_midnight_ms,
            "orgTzOffsetMinutes": 180
        }),
        before_midnight_ms,
    )?
    .data;
    assert_eq!(dec["asOfLocalDate"], "2026-12-31");
    assert_eq!(dec["periodMonth"], "2026-12");
    assert_eq!(dec["planStatus"], "published");
    assert_eq!(dec["selectedRevision"]["revisionNo"], 1);
    assert_eq!(dec["selectedRevision"]["basisRef"], "dec-plan-v1");
    assert_eq!(dec["reconciliationComplete"], true);
    assert_eq!(dec["factStatus"], "confirmed");
    assert_eq!(dec["factBasis"], "confirmed_bank_debit");
    assert_eq!(dec["plan"]["minor"], "10000000");
    assert_eq!(dec["fact"]["minor"], "6000000");
    assert_eq!(dec["factMinusPlan"]["minor"], "-4000000");
    assert_eq!(dec["varianceSign"], "under_plan");
    let snap_id = dec["factSnapshotId"]
        .as_str()
        .ok_or("missing server-derived factSnapshotId")?;
    assert!(snap_id.starts_with("snp_b28_"), "snap_id={snap_id}");
    assert_eq!(
        dec["factEvidenceRefs"],
        json!([tx_1.as_str(), tx_2.as_str()])
    );

    // 2. After midnight -> selects January v2 (12M), incomplete reconciliation (no Jan B28 rows).
    let jan = tax::query(
        &conn,
        &ctx_a,
        PLAN_FACT,
        &json!({
            "limitId": lim_1,
            "schemaVersion": 1,
            "asOfEpochMs": after_midnight_ms,
            "orgTzOffsetMinutes": 180
        }),
        after_midnight_ms,
    )?
    .data;
    assert_eq!(jan["asOfLocalDate"], "2027-01-01");
    assert_eq!(jan["periodMonth"], "2027-01");
    assert_eq!(jan["selectedRevision"]["revisionNo"], 2);
    assert_eq!(jan["plan"]["minor"], "12000000");
    assert_eq!(jan["reconciliationComplete"], false);
    assert_eq!(jan["factStatus"], "incomplete_reconciliation");
    assert!(jan["fact"].is_null());
    assert!(jan["factMinusPlan"].is_null());
    assert!(jan["factSnapshotId"].is_null());

    // 3. Re-selecting December v1 after midnight returns identical DB-derived snapshot & -4M.
    let v1_replay = tax::query(
        &conn,
        &ctx_a,
        PLAN_FACT,
        &json!({
            "limitId": lim_1,
            "schemaVersion": 1,
            "periodMonth": "2026-12",
            "revisionNo": 1,
            "asOfEpochMs": after_midnight_ms,
            "orgTzOffsetMinutes": 180
        }),
        after_midnight_ms,
    )?
    .data;
    assert_eq!(v1_replay["activeRevisionNo"], 2);
    assert_eq!(v1_replay["selectedRevision"]["revisionNo"], 1);
    assert_eq!(v1_replay["factMinusPlan"]["minor"], "-4000000");
    assert_eq!(v1_replay["factSnapshotId"], dec["factSnapshotId"]);
    assert_eq!(v1_replay["factEvidenceRefs"], dec["factEvidenceRefs"]);

    // 4. Confirmed zero expense (reconciled B28 day, 0 settled debits) vs empty plan.
    let zero_vs_plan = tax::query(
        &conn,
        &ctx_a,
        PLAN_FACT,
        &json!({"limitId": lim_zero, "periodMonth": "2027-02"}),
        after_midnight_ms,
    )?
    .data;
    assert_eq!(zero_vs_plan["planStatus"], "published");
    assert_eq!(zero_vs_plan["factStatus"], "confirmed_zero");
    assert_eq!(zero_vs_plan["factBasis"], "zero_confirmed_expense");
    assert_eq!(zero_vs_plan["fact"]["minor"], "0");
    assert_eq!(zero_vs_plan["factMinusPlan"]["minor"], "-10000000");

    let empty_plan = tax::query(
        &conn,
        &ctx_a,
        PLAN_FACT,
        &json!({"limitId": lim_zero, "periodMonth": "2027-03"}),
        after_midnight_ms,
    )?
    .data;
    assert_eq!(empty_plan["planStatus"], "no_plan");
    assert!(empty_plan["plan"].is_null());
    assert!(empty_plan["factMinusPlan"].is_null());

    // 5. Negative checks: client-spoofed confirmedFact rejected, ORG_B blocked, version 2 -> 426.
    let spoof = tax::query(
        &conn,
        &ctx_a,
        PLAN_FACT,
        &json!({
            "limitId": lim_1,
            "periodMonth": "2026-12",
            "confirmedFact": money(1)
        }),
        after_midnight_ms,
    )
    .expect_err("client-supplied confirmedFact must be rejected");
    assert_eq!(spoof.status, 422);

    let err_org = tax::query(
        &conn,
        &ctx_b,
        PLAN_FACT,
        &json!({"limitId": lim_1, "periodMonth": "2026-12"}),
        after_midnight_ms,
    )
    .expect_err("ORG_B must not read ORG_A plan-fact");
    assert!(matches!(err_org.status, 403 | 404));

    let err_ver = tax::query(
        &conn,
        &ctx_a,
        PLAN_FACT,
        &json!({"limitId": lim_1, "periodMonth": "2026-12", "schemaVersion": 2}),
        after_midnight_ms,
    )
    .expect_err("unsupported schemaVersion");
    assert_eq!(err_ver.status, 426);

    // 6. GAP_DETECTED in B28 withdraws reconciliation completeness and suppresses variance.
    conn.execute(
        "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status) VALUES(?1,?2,?3,'2026-12-30','RUB',10000000,0,0,10000000,9999000,0,1000,'GAP_DETECTED')",
        params![org_a.as_str(), bdb_gap.as_str(), acc_1.as_str()],
    )?;
    let gapped = tax::query(
        &conn,
        &ctx_a,
        PLAN_FACT,
        &json!({"limitId": lim_1, "periodMonth": "2026-12", "revisionNo": 1}),
        after_midnight_ms,
    )?
    .data;
    assert_eq!(gapped["reconciliationComplete"], false);
    assert_eq!(gapped["factStatus"], "incomplete_reconciliation");
    assert!(gapped["fact"].is_null());
    assert!(gapped["factMinusPlan"].is_null());
    assert!(gapped["factSnapshotId"].is_null());

    println!(
        "budget_plan_fact_dispatch ok elapsed_ms={}",
        t0.elapsed().as_millis()
    );
    Ok(())
}
