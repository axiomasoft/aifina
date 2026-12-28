//! Real file-backed SQLite 3.54 STRICT tests for treasurer deferral decisions (`B45b`).
//!
//! Covers Z125 baseline, Z139 reject/approve + live B32 calendar rebuild + second independent
//! deferral preserving full date history across DB reopen, B43 in-flight handoff guards
//! (`bnk_payment_order_58n` and `bnk_sync_job`), reschedule policy & `bec_quarantine_hold`,
//! B39 `BudgetLimitPool` execution limit and cross-month target revision checks, and Z140 drift.
#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Instant;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, SessionId,
    TenantCtx, TenantId, canonicalize_jcs_string,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use aifina_store_sqlite::{
    adapters::tax,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_treasury::adapters::sql::treasury_requests::{
    CALENDAR, DEFERRAL_DECIDE, DEFERRAL_GRANT_KEY_PREFIX, DEFERRAL_LOOKUP,
    DEFERRAL_POLICY_KEY_PREFIX, DEFERRAL_REQUEST,
};
use zeroize::Zeroizing;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000_000;
const DIR_RENT: &str = "dir_01J00000000000000000000239";
const ART_RENT: &str = "art_01J00000000000000000000239";
const CONN_1: &str = "bcn_01J00000000000000000000239";
const ACC_1: &str = "acc_01J00000000000000000000239";
const PTY_1: &str = "pty_01J00000000000000000000239";
const LIM_DEC: &str = "lim_01J00000000000000000000239";
const LIM_JAN: &str = "lim_01J00000000000000000000240";
const REV_DEC: &str = "brv_01J00000000000000000000239";
const REV_JAN: &str = "brv_01J00000000000000000000240";
const PAY_RENT: &str = "pay_01J00000000000000000000239";
const PAY_SUPPLY: &str = "pay_01J00000000000000000000240";
const SNAP_V1: &str = "snp_01J00000000000000000000239";
const SNAP_V2: &str = "snp_01J00000000000000000000240";
const DIGEST_ZERO: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000001";
const DIGEST_JAN: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000002";

fn ctx_for(
    org_id: OrgId,
    tenant_id: TenantId,
    actor_id: ActorId,
    role: &str,
    read_sensitive: bool,
    policy_epoch: u64,
) -> TenantCtx {
    TenantCtx {
        org_id,
        tenant_id,
        actor_id,
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 5),
        active_role_id: role.into(),
        visible_direction_ids: "*".into(),
        read_sensitive,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn open_host(db_path: &Path) -> Test<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        db_path,
        &Zeroizing::new([9; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn init_schema(db: &Connection) -> Test {
    for spec in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    db.execute_batch(&aifina_schema_gen::budget_version_tables::upgrade_sql(false)?)?;
    Ok(())
}

fn seed_grant(
    db: &Connection,
    org_id: &OrgId,
    actor_id: &ActorId,
    can_request: bool,
    can_decide: bool,
    basis_accessible: bool,
    policy_epoch: u64,
) -> Test {
    let key = format!("{DEFERRAL_GRANT_KEY_PREFIX}{actor_id}");
    let val = canonicalize_jcs_string(&json!({
        "canRequest": can_request,
        "canDecide": can_decide,
        "basisAccessible": basis_accessible,
        "policyEpoch": policy_epoch,
    }))?;
    let id = PrefixedUlid::generate("cfg")?;
    db.execute(
        "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
         VALUES(?1,?2,?3,?4,?5,'json',?6,?3) \
         ON CONFLICT(org_id,key) DO UPDATE SET value=excluded.value,declaration_version=excluded.declaration_version,updated_at=excluded.updated_at",
        params![id.as_str(), org_id.as_str(), NOW, key, val, policy_epoch as i64],
    )?;
    Ok(())
}

fn seed_snapshot(db: &Connection, org_id: &OrgId, snap_id: &str) -> Test {
    db.execute(
        "INSERT INTO trs_cash_forecast_snap(id,org_id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs) \
         VALUES(?1,?2,'2026-12-28',30,'RUB',28000000,0,-19000000,-19000000,-19000000,'2026-12-28','2026-12-28','2026-12-28','[]','Z125','[]','[]')",
        params![snap_id, org_id.as_str()],
    )?;
    Ok(())
}

fn seed_z125_fixture(
    db: &Connection,
    org_a: &OrgId,
    tenant_a: &TenantId,
    maker: &ActorId,
    treasurer: &ActorId,
) -> Test {
    init_schema(db)?;
    let org = org_a.as_str();
    db.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Org A','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![org, tenant_a.as_str()],
    )?;
    db.execute(
        "INSERT INTO ref_direction(id,org_id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Rent','rent',1,'/')",
        params![DIR_RENT, org],
    )?;
    db.execute(
        "INSERT INTO ref_article(id,org_id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) \
         VALUES(?1,?2,1,'Rent expense','rent expense',1,'/',1,'EXPENSE','DEDUCTIBLE')",
        params![ART_RENT, org],
    )?;
    db.execute(
        "INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'tochka','local')",
        params![CONN_1, org],
    )?;
    db.execute(
        "INSERT INTO bnk_account(id,org_id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,'40702810000000000239','044525225','RUB')",
        params![ACC_1, org, CONN_1],
    )?;
    db.execute(
        "INSERT INTO bnk_daily_balance(id,org_id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status) \
         VALUES('bdb_01J00000000000000000000239',?1,?2,'2026-12-28','RUB',28000000,0,0,28000000,28000000,0,0,'RECONCILED')",
        params![org, ACC_1],
    )?;
    db.execute(
        "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
         VALUES(?1,?2,1,'LEGAL_ENTITY','Landlord A','landlord a','{}',1,0,'/')",
        params![PTY_1, org],
    )?;
    db.execute(
        "INSERT INTO trs_bdds_limit(id,org_id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',60000000,47000000,7000000,'BLOCKING_ESCALATE')",
        params![LIM_DEC, org],
    )?;
    db.execute(
        "INSERT INTO trs_budget_scope(id,org_id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2026-12')",
        params![LIM_DEC, org, DIR_RENT, ART_RENT],
    )?;
    db.execute(
        "INSERT INTO trs_budget_revision(id,org_id,limit_id,revision_no,schema_version,period_month,period_start_day,period_end_day,currency_code,plan_limit_minor,execution_limit_minor,policy,execution_policy,author_principal_id,basis_ref,policy_epoch,attempt_key,intent_digest,published_at_ms) \
         VALUES(?1,?2,?3,1,1,'2026-12','2026-12-01','2026-12-31','RUB',60000000,60000000,'BLOCKING_ESCALATE','BLOCKING_ESCALATE',?4,'dec_plan_v1',7,'pub-dec-2026-v1',?5,?6)",
        params![REV_DEC, org, LIM_DEC, treasurer.as_str(), DIGEST_ZERO, NOW],
    )?;
    db.execute(
        "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,split_status,updated_at_ms) \
         VALUES(?1,?2,'RUB',1,?3,1,47000000,47000000,7000000,'VERIFIED',?4)",
        params![LIM_DEC, org, REV_DEC, NOW],
    )?;
    // Rent: 18M total, 7M paid (R preserved), 11M remaining on 2026-12-28.
    db.execute(
        "INSERT INTO trs_payment_request(id,org_id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold) \
         VALUES(?1,?2,?3,?4,?5,?6,'40702810999999999239','RUB','2026-12-28',5,1,18000000,'{}',7000000,'PARTIALLY_PAID',0)",
        params![PAY_RENT, org, LIM_DEC, ACC_1, PTY_1, maker.as_str()],
    )?;
    // Supply: 36M on 2026-12-28. Combined Z125 outflow = 47M, opening = 28M -> -19M.
    db.execute(
        "INSERT INTO trs_payment_request(id,org_id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold) \
         VALUES(?1,?2,?3,?4,?5,?6,'40702810999999999240','RUB','2026-12-28',5,2,36000000,'{}',0,'APPROVED_IN_CALENDAR',0)",
        params![PAY_SUPPLY, org, LIM_DEC, ACC_1, PTY_1, maker.as_str()],
    )?;
    seed_snapshot(db, org_a, SNAP_V1)?;
    seed_grant(db, org_a, maker, true, false, true, 7)?;
    seed_grant(db, org_a, treasurer, false, true, true, 7)?;
    Ok(())
}

fn run_cmd(
    db: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idem: &str,
) -> Result<Value, ProblemDetails> {
    let mut call_ctx = ctx.clone();
    call_ctx.correlation_id = CommandReceiptId::generate();
    let raw = tax::command(db, &call_ctx, key, payload, idem, NOW)?;
    serde_json::from_str(&raw).map_err(|e| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            .with_status(422)
    })
}

fn run_query(db: &Connection, ctx: &TenantCtx, key: &str, filters: &Value) -> Test<Value> {
    Ok(tax::query(db, ctx, key, filters, NOW)?.data)
}

fn insert_order(db: &Connection, org: &str, state: &str) -> Test {
    let form_jcs = canonicalize_jcs_string(&json!({
        "kind": "COMMERCIAL",
        "orderId": PAY_RENT,
    }))?;
    db.execute(
        "INSERT INTO bnk_payment_order_58n(id,org_id,account_id,payee_party_id,order_kind,document_number,document_date,amount_minor,currency_code,state,purpose_24,payee_account,payee_bic,order_jcs,external_draft_id,bank_signoff_url) \
         VALUES(?1,?2,?3,?4,'COMMERCIAL','123','2026-12-28',11000000,'RUB',?5,'Rent remainder','40702810999999999239','044525225',?6,?7,?8) \
         ON CONFLICT(org_id,id) DO UPDATE SET state=excluded.state, external_draft_id=excluded.external_draft_id, bank_signoff_url=excluded.bank_signoff_url",
        params![
            PAY_RENT,
            org,
            ACC_1,
            PTY_1,
            state,
            form_jcs,
            if state == "EXPORTED_FOR_HUMAN_SIGN_IN_BANK" { Some("ext-1") } else { None },
            if state == "EXPORTED_FOR_HUMAN_SIGN_IN_BANK" { Some("https://bank.local/sign") } else { None },
        ],
    )?;
    Ok(())
}

/// Z125 + Z139 end-to-end on real file-backed SQLite 3.54: reject keeps -19M on Dec 28;
/// approve moves one rent remainder to Dec 30 (-8M Dec 28, -19M Dec 30, R=7M preserved);
/// second independent deferral moves Dec 30 -> Dec 31 preserving all 3 dates across reopen.
#[tokio::test]
async fn sqlite_deferral_decision_z125_z139_reject_approve_second_move_and_reopen() -> Test {
    let t0 = Instant::now();
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("deferral_decision_z139.db");
    let org_a = OrgId::from_parts(1, 0, 1);
    let tenant_a = TenantId::from_parts(1, 0, 2);
    let maker = ActorId::from_parts(1, 0, 3);
    let treasurer = ActorId::from_parts(1, 0, 4);

    let maker_ctx = ctx_for(
        org_a.clone(),
        tenant_a.clone(),
        maker.clone(),
        "bank_treasury_operator",
        true,
        7,
    );
    let treasurer_ctx = ctx_for(
        org_a.clone(),
        tenant_a.clone(),
        treasurer.clone(),
        "cfo",
        true,
        7,
    );

    {
        let host = open_host(&db_path)?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        seed_z125_fixture(db, &org_a, &tenant_a, &maker, &treasurer)?;

        // Baseline Z125 via real B32 calendar query.
        let baseline = run_query(db, &treasurer_ctx, CALENDAR, &json!({}))?;
        assert_eq!(baseline.as_array().map(Vec::len), Some(1));
        assert_eq!(baseline[0]["day"], "2026-12-28");
        assert_eq!(baseline[0]["outflow"]["minor"], "47000000");
        assert_eq!(baseline[0]["closing"]["minor"], "-19000000");

        // 1. Register deferral request 1 (to be rejected).
        let req_reject = json!({
            "attemptKey": "z139-reject-sql-0001",
            "obligationId": PAY_RENT,
            "sourceDay": "2026-12-28",
            "requestedDay": "2026-12-30",
            "reason": "ask_defer_rent",
            "snapshotId": SNAP_V1,
            "requestedRemainder": { "minor": "11000000", "currency": "RUB" },
        });
        run_cmd(
            db,
            &maker_ctx,
            DEFERRAL_REQUEST,
            &req_reject,
            "idem-b45b-r1",
        )?;

        // Requester lacks independent treasurer decision right -> 403.
        let denied = run_cmd(
            db,
            &maker_ctx,
            DEFERRAL_DECIDE,
            &json!({ "attemptKey": "z139-reject-sql-0001", "approve": false, "decisionReason": "self" }),
            "idem-b45b-self",
        )
        .unwrap_err();
        assert_eq!(denied.status, 403);
        assert_eq!(denied.code, "aifina.treasury.deferral_decision_forbidden");

        // Revoked basis access (p7 -> p8) -> 403 zero leak.
        seed_grant(db, &org_a, &treasurer, false, true, false, 8)?;
        let revoked = run_cmd(
            db,
            &ctx_for(org_a.clone(), tenant_a.clone(), treasurer.clone(), "cfo", true, 8),
            DEFERRAL_DECIDE,
            &json!({ "attemptKey": "z139-reject-sql-0001", "approve": false, "decisionReason": "x" }),
            "idem-b45b-revoked",
        )
        .unwrap_err();
        assert_eq!(revoked.status, 403);
        assert_eq!(revoked.code, "aifina.treasury.basis_access_denied");
        seed_grant(db, &org_a, &treasurer, false, true, true, 7)?;

        // Treasurer rejects -> planned_day stays 2026-12-28, min -19M on Dec 28.
        let rejected = run_cmd(
            db,
            &treasurer_ctx,
            DEFERRAL_DECIDE,
            &json!({
                "attemptKey": "z139-reject-sql-0001",
                "approve": false,
                "decisionReason": "landlord_requires_dec_28"
            }),
            "idem-b45b-rej",
        )?;
        assert_eq!(rejected["status"], "REJECTED");
        assert_eq!(rejected["effectiveDay"], "2026-12-28");
        assert_eq!(rejected["decisionReason"], "landlord_requires_dec_28");
        assert_eq!(rejected["dateHistory"].as_array().map(Vec::len), Some(1));
        assert_eq!(rejected["calendar"]["minDay"], "2026-12-28");
        assert_eq!(rejected["calendar"]["minClosing"]["minor"], "-19000000");

        // 2. Register deferral request 2 (to be approved: Dec 28 -> Dec 30).
        let req_approve = json!({
            "attemptKey": "z139-approve-sql-0002",
            "obligationId": PAY_RENT,
            "sourceDay": "2026-12-28",
            "requestedDay": "2026-12-30",
            "reason": "agreed_with_landlord",
            "snapshotId": SNAP_V1,
            "requestedRemainder": { "minor": "11000000", "currency": "RUB" },
        });
        run_cmd(
            db,
            &maker_ctx,
            DEFERRAL_REQUEST,
            &req_approve,
            "idem-b45b-r2",
        )?;

        let decide_payload = json!({
            "attemptKey": "z139-approve-sql-0002",
            "approve": true,
            "decisionReason": "approved_before_handoff"
        });
        let approved = run_cmd(
            db,
            &treasurer_ctx,
            DEFERRAL_DECIDE,
            &decide_payload,
            "idem-b45b-a1",
        )?;
        assert_eq!(approved["status"], "APPROVED");
        assert_eq!(approved["effectiveDay"], "2026-12-30");
        assert_eq!(approved["revision"], 2);
        assert_eq!(approved["idempotencyReplayed"], false);
        assert_eq!(approved["paidRPreserved"]["minor"], "7000000");
        assert_eq!(approved["calendar"]["firstNegativeDay"], "2026-12-28");
        assert_eq!(
            approved["calendar"]["firstNegativeClosing"]["minor"],
            "-8000000"
        );
        assert_eq!(approved["calendar"]["minDay"], "2026-12-30");
        assert_eq!(approved["calendar"]["minClosing"]["minor"], "-19000000");
        assert_eq!(
            approved["calendar"]["closings"]
                .as_object()
                .map(|m| m.len()),
            Some(2)
        );
        assert_eq!(approved["dateHistory"].as_array().map(Vec::len), Some(2));

        // Live B32 CALENDAR query shows supply 36M on Dec 28 (-8M closing) and rent 11M on Dec 30.
        let cal_after = run_query(db, &treasurer_ctx, CALENDAR, &json!({}))?;
        assert_eq!(cal_after.as_array().map(Vec::len), Some(2));
        assert_eq!(cal_after[0]["day"], "2026-12-28");
        assert_eq!(cal_after[0]["outflow"]["minor"], "36000000");
        assert_eq!(cal_after[0]["closing"]["minor"], "-8000000");
        assert_eq!(cal_after[1]["day"], "2026-12-30");
        assert_eq!(cal_after[1]["outflow"]["minor"], "11000000");

        // Exact replay is idempotent; conflicting decision -> 409.
        let replayed = run_cmd(
            db,
            &treasurer_ctx,
            DEFERRAL_DECIDE,
            &decide_payload,
            "idem-b45b-a2",
        )?;
        assert_eq!(replayed["idempotencyReplayed"], true);
        assert_eq!(replayed["revision"], 2);
        let conflict = run_cmd(
            db,
            &treasurer_ctx,
            DEFERRAL_DECIDE,
            &json!({ "attemptKey": "z139-approve-sql-0002", "approve": false, "decisionReason": "flip" }),
            "idem-b45b-flip",
        )
        .unwrap_err();
        assert_eq!(conflict.status, 409);
        assert_eq!(conflict.code, "aifina.treasury.deferral_already_decided");

        // 3. Second independent deferral decision: Dec 30 -> Dec 31, preserving all 3 dates in history.
        let req_second = json!({
            "attemptKey": "z139-move-second-0003",
            "obligationId": PAY_RENT,
            "sourceDay": "2026-12-30",
            "requestedDay": "2026-12-31",
            "reason": "extended_grace_period",
            "snapshotId": SNAP_V1,
            "requestedRemainder": { "minor": "11000000", "currency": "RUB" },
        });
        run_cmd(
            db,
            &maker_ctx,
            DEFERRAL_REQUEST,
            &req_second,
            "idem-b45b-r3",
        )?;
        let moved2 = run_cmd(
            db,
            &treasurer_ctx,
            DEFERRAL_DECIDE,
            &json!({
                "attemptKey": "z139-move-second-0003",
                "approve": true,
                "decisionReason": "second_separate_decision"
            }),
            "idem-b45b-a3",
        )?;
        assert_eq!(moved2["effectiveDay"], "2026-12-31");
        assert_eq!(moved2["revision"], 3);
        let days: Vec<&str> = moved2["dateHistory"]
            .as_array()
            .ok_or("history")?
            .iter()
            .filter_map(|e| e["effectiveDay"].as_str())
            .collect();
        assert_eq!(days, vec!["2026-12-28", "2026-12-30", "2026-12-31"]);

        tx.commit()?;
    }

    // Reopen brand new SQLite session from disk and verify durable state + full history.
    {
        let host2 = open_host(&db_path)?;
        let tx = host2.begin_immediate_write().await?;
        let db = tx.conn()?;
        let (planned_day, paid_minor): (String, i64) = db.query_row(
            "SELECT planned_day, paid_minor FROM trs_payment_request WHERE org_id=?1 AND id=?2",
            params![org_a.as_str(), PAY_RENT],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(planned_day, "2026-12-31");
        assert_eq!(paid_minor, 7_000_000);

        let recovered = run_query(
            db,
            &treasurer_ctx,
            DEFERRAL_LOOKUP,
            &json!({ "attemptKey": "z139-move-second-0003" }),
        )?;
        assert_eq!(recovered["effectiveDay"], "2026-12-31");
        assert_eq!(recovered["revision"], 3);
        assert_eq!(recovered["dateHistory"].as_array().map(Vec::len), Some(3));
        tx.commit()?;
    }

    println!("B45B_SQLITE_Z139_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Real SQL guards in B45b: B43 order/sync-job in-flight handoff, reschedule policy,
/// B39 execution limit (`BudgetLimitPool`) & cross-month verified revision, and Z140 drift.
#[tokio::test]
async fn sqlite_deferral_decision_guards_b43_b39_reschedule_and_z140_drift() -> Test {
    let t0 = Instant::now();
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("deferral_decision_guards.db");
    let org_a = OrgId::from_parts(1, 0, 1);
    let tenant_a = TenantId::from_parts(1, 0, 2);
    let maker = ActorId::from_parts(1, 0, 3);
    let treasurer = ActorId::from_parts(1, 0, 4);

    let maker_ctx = ctx_for(
        org_a.clone(),
        tenant_a.clone(),
        maker.clone(),
        "bank_treasury_operator",
        true,
        7,
    );
    let treasurer_ctx = ctx_for(
        org_a.clone(),
        tenant_a.clone(),
        treasurer.clone(),
        "cfo",
        true,
        7,
    );
    let org = org_a.as_str();

    let host = open_host(&db_path)?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    seed_z125_fixture(db, &org_a, &tenant_a, &maker, &treasurer)?;

    // Register cross-month deferral request (2026-12-28 -> 2027-01-05).
    run_cmd(
        db,
        &maker_ctx,
        DEFERRAL_REQUEST,
        &json!({
            "attemptKey": "z140-guards-sql-0001",
            "obligationId": PAY_RENT,
            "sourceDay": "2026-12-28",
            "requestedDay": "2027-01-05",
            "reason": "cross_month_guard_test",
            "snapshotId": SNAP_V1,
            "requestedRemainder": { "minor": "11000000", "currency": "RUB" },
        }),
        "idem-g-r1",
    )?;
    let decide_cmd = json!({
        "attemptKey": "z140-guards-sql-0001",
        "approve": true,
        "decisionReason": "try_approve_guarded"
    });

    // 1. B43: bnk_payment_order_58n VALIDATED blocks deferral.
    insert_order(db, org, "VALIDATED")?;
    let err_order =
        run_cmd(db, &treasurer_ctx, DEFERRAL_DECIDE, &decide_cmd, "idem-g-1").unwrap_err();
    assert_eq!(err_order.status, 409);
    assert_eq!(err_order.code, "aifina.treasury.handoff_in_flight");

    // 2. B43: order back to DRAFT, but open bnk_sync_job QUEUED still blocks deferral.
    insert_order(db, org, "DRAFT")?;
    db.execute(
        "INSERT INTO bnk_sync_job(id,org_id,connection_id,job_kind,request_key,request_jcs,state,dispatch_fence,dispatch_until_ms) \
         VALUES(?1,?2,?3,'DRAFT','sync-req-1','{}','QUEUED',0,0)",
        params![PAY_RENT, org, CONN_1],
    )?;
    let err_job =
        run_cmd(db, &treasurer_ctx, DEFERRAL_DECIDE, &decide_cmd, "idem-g-2").unwrap_err();
    assert_eq!(err_job.status, 409);
    assert_eq!(err_job.code, "aifina.treasury.handoff_in_flight");
    db.execute(
        "UPDATE bnk_sync_job SET state='DONE' WHERE org_id=?1 AND id=?2",
        params![org, PAY_RENT],
    )?;

    // 3. Explicit contract reschedule prohibition blocks deferral.
    let policy_key = format!("{DEFERRAL_POLICY_KEY_PREFIX}{PAY_RENT}");
    let policy_id = PrefixedUlid::generate("cfg")?;
    db.execute(
        "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
         VALUES(?1,?2,?3,?4,'{\"rescheduleAllowed\":false}','json',7,?3)",
        params![policy_id.as_str(), org, NOW, policy_key],
    )?;
    let err_pol =
        run_cmd(db, &treasurer_ctx, DEFERRAL_DECIDE, &decide_cmd, "idem-g-3").unwrap_err();
    assert_eq!(err_pol.status, 409);
    assert_eq!(err_pol.code, "aifina.treasury.reschedule_forbidden");
    db.execute(
        "UPDATE org_setting SET value='{\"rescheduleAllowed\":true}' WHERE org_id=?1 AND key=?2",
        params![org, policy_key],
    )?;

    // 4. B39: source execution limit exceeded via trs_budget_counter + BudgetLimitPool.
    db.execute(
        "UPDATE trs_budget_counter SET executed_minor=20000000 WHERE org_id=?1 AND id=?2",
        params![org, LIM_DEC],
    )?;
    let err_exec =
        run_cmd(db, &treasurer_ctx, DEFERRAL_DECIDE, &decide_cmd, "idem-g-4").unwrap_err();
    assert_eq!(err_exec.status, 409);
    assert_eq!(err_exec.code, "aifina.treasury.execution_limit_exceeded");
    db.execute(
        "UPDATE trs_budget_counter SET executed_minor=7000000 WHERE org_id=?1 AND id=?2",
        params![org, LIM_DEC],
    )?;

    // 4b. B39: UNSPLIT_LEGACY_HOLD blocks approval.
    db.execute(
        "UPDATE trs_budget_counter SET split_status='UNSPLIT_LEGACY_HOLD', request_reserved_minor=NULL, execution_reserved_minor=NULL, executed_minor=NULL, legacy_unsplit_reserved_minor=47000000 WHERE org_id=?1 AND id=?2",
        params![org, LIM_DEC],
    )?;
    let err_unsplit = run_cmd(
        db,
        &treasurer_ctx,
        DEFERRAL_DECIDE,
        &decide_cmd,
        "idem-g-4b",
    )
    .unwrap_err();
    assert_eq!(err_unsplit.status, 409);
    assert_eq!(
        err_unsplit.code,
        "aifina.treasury.budget_unsplit_legacy_hold"
    );
    db.execute(
        "UPDATE trs_budget_counter SET split_status='VERIFIED', request_reserved_minor=47000000, execution_reserved_minor=47000000, executed_minor=7000000, legacy_unsplit_reserved_minor=NULL WHERE org_id=?1 AND id=?2",
        params![org, LIM_DEC],
    )?;

    // 5. B39: cross-month move without verified 2027-01 budget revision stops.
    let err_month =
        run_cmd(db, &treasurer_ctx, DEFERRAL_DECIDE, &decide_cmd, "idem-g-5").unwrap_err();
    assert_eq!(err_month.status, 409);
    assert_eq!(
        err_month.code,
        "aifina.treasury.month_limit_transfer_required"
    );

    // Seed verified 2027-01 target budget line with insufficient execution limit (5M < 11M) -> 409 execution_limit_exceeded.
    db.execute(
        "INSERT INTO trs_bdds_limit(id,org_id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',20000000,0,0,'BLOCKING_ESCALATE')",
        params![LIM_JAN, org],
    )?;
    db.execute(
        "INSERT INTO trs_budget_scope(id,org_id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2027-01')",
        params![LIM_JAN, org, DIR_RENT, ART_RENT],
    )?;
    db.execute(
        "INSERT INTO trs_budget_revision(id,org_id,limit_id,revision_no,schema_version,period_month,period_start_day,period_end_day,currency_code,plan_limit_minor,execution_limit_minor,policy,execution_policy,author_principal_id,basis_ref,policy_epoch,attempt_key,intent_digest,published_at_ms) \
         VALUES(?1,?2,?3,1,1,'2027-01','2027-01-01','2027-01-31','RUB',20000000,5000000,'BLOCKING_ESCALATE','BLOCKING_ESCALATE',?4,'jan_plan_v1',7,'pub-jan-2027-v1',?5,?6)",
        params![REV_JAN, org, LIM_JAN, treasurer.as_str(), DIGEST_JAN, NOW],
    )?;
    db.execute(
        "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,split_status,updated_at_ms) \
         VALUES(?1,?2,'RUB',1,?3,1,0,0,0,'VERIFIED',?4)",
        params![LIM_JAN, org, REV_JAN, NOW],
    )?;
    let err_target_exec =
        run_cmd(db, &treasurer_ctx, DEFERRAL_DECIDE, &decide_cmd, "idem-g-6").unwrap_err();
    assert_eq!(err_target_exec.status, 409);
    assert_eq!(
        err_target_exec.code,
        "aifina.treasury.execution_limit_exceeded"
    );

    // 6. Z140 concurrent payment remainder drift (11M -> 9M) & snapshot drift both stop approval.
    db.execute(
        "UPDATE trs_payment_request SET paid_minor=9000000 WHERE org_id=?1 AND id=?2",
        params![org, PAY_RENT],
    )?;
    let err_rem = run_cmd(
        db,
        &treasurer_ctx,
        DEFERRAL_DECIDE,
        &decide_cmd,
        "idem-g-6b",
    )
    .unwrap_err();
    assert_eq!(err_rem.status, 409);
    assert_eq!(err_rem.code, "aifina.treasury.remainder_changed");
    db.execute(
        "UPDATE trs_payment_request SET paid_minor=7000000 WHERE org_id=?1 AND id=?2",
        params![org, PAY_RENT],
    )?;

    seed_snapshot(db, &org_a, SNAP_V2)?;
    let err_snap =
        run_cmd(db, &treasurer_ctx, DEFERRAL_DECIDE, &decide_cmd, "idem-g-7").unwrap_err();
    assert_eq!(err_snap.status, 409);
    assert_eq!(err_snap.code, "aifina.treasury.snapshot_version_changed");

    // Verify DB planned_day was never mutated by any rejected/blocked attempt.
    let planned_day: String = db.query_row(
        "SELECT planned_day FROM trs_payment_request WHERE org_id=?1 AND id=?2",
        params![org, PAY_RENT],
        |r| r.get(0),
    )?;
    assert_eq!(planned_day, "2026-12-28");

    // 7. On a fresh 2027-01 revision with sufficient execution limit (20M) and SNAP_V2, approval succeeds!
    db.execute(
        "INSERT INTO trs_budget_revision(id,org_id,limit_id,revision_no,schema_version,period_month,period_start_day,period_end_day,currency_code,plan_limit_minor,execution_limit_minor,policy,execution_policy,author_principal_id,basis_ref,policy_epoch,attempt_key,intent_digest,published_at_ms) \
         VALUES('brv_01J00000000000000000000241',?1,?2,2,1,'2027-01','2027-01-01','2027-01-31','RUB',20000000,20000000,'BLOCKING_ESCALATE','BLOCKING_ESCALATE',?3,'jan_plan_v2',7,'pub-jan-2027-v2','sha256:0000000000000000000000000000000000000000000000000000000000000003',?4)",
        params![org, LIM_JAN, treasurer.as_str(), NOW],
    )?;
    db.execute(
        "UPDATE trs_budget_counter SET active_revision_id='brv_01J00000000000000000000241', active_revision_no=2 WHERE org_id=?1 AND id=?2",
        params![org, LIM_JAN],
    )?;
    // Concurrent payment lowers remainder from 11M to 9M -> old 11M request cannot pass.
    db.execute(
        "UPDATE trs_payment_request SET paid_minor=9000000 WHERE org_id=?1 AND id=?2",
        params![org, PAY_RENT],
    )?;
    run_cmd(
        db,
        &maker_ctx,
        DEFERRAL_REQUEST,
        &json!({
            "attemptKey": "z140-cross-ok-sql-0002",
            "obligationId": PAY_RENT,
            "sourceDay": "2026-12-28",
            "requestedDay": "2027-01-05",
            "reason": "fresh_remainder_cross_month",
            "snapshotId": SNAP_V2,
            "requestedRemainder": { "minor": "9000000", "currency": "RUB" },
        }),
        "idem-g-r2",
    )?;
    let approved = run_cmd(
        db,
        &treasurer_ctx,
        DEFERRAL_DECIDE,
        &json!({
            "attemptKey": "z140-cross-ok-sql-0002",
            "approve": true,
            "decisionReason": "verified_jan_revision_and_9m_remainder"
        }),
        "idem-g-a2",
    )?;
    assert_eq!(approved["status"], "APPROVED");
    assert_eq!(approved["effectiveDay"], "2027-01-05");
    assert_eq!(approved["requestedRemainder"]["minor"], "9000000");
    assert_eq!(approved["paidRPreserved"]["minor"], "9000000");

    tx.commit()?;
    println!("B45B_SQLITE_GUARDS_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}
