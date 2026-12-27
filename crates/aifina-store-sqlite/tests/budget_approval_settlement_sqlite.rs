//! Real file-backed `SqliteLifecycleHost` protocol tests covering budget approval,
//! escalation rejection, concurrent reservation/rollback, and dual-register settlement
//! against baseline DDL + forward migration `0018` (`trs_budget_counter`).
#![forbid(unsafe_code)]

use aifina_authz::{AdaptiveSodEngine, SodGovernanceMode};
use aifina_core::{
    AccountId, ActorId, CommandReceiptId, OrgId, PartyId, PaymentId, PrefixedUlid, ProblemDetails,
    SessionId, TenantCtx,
};
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, budget_version_tables};
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::treasury_requests::{
        APPROVE, AUTHORIZATION, ApprovalContext, PREFLIGHT_DIR, SETTLE,
    },
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile},
};
use aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REJECT;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Instant};
use tokio::sync::Barrier;

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT: &str = "ten_01J00000000000000000000001";
const DAY: &str = "2026-12-21";
const INN: &str = "7727406020";
const PAYER_ACC20: &str = "40702810200000000001";
const PAYEE_ACC20: &str = "40702810500000000002";
const NOW_S: i64 = 1_766_300_000;
const DB_KEY: [u8; 32] = [7; 32];

struct Ids {
    org: OrgId,
    cid: PaymentId,
    acc: PaymentId,
    imp: PrefixedUlid,
    gl: AccountId,
    payee: PartyId,
    dir: PrefixedUlid,
    art: PrefixedUlid,
    lim: PrefixedUlid,
    initiator: ActorId,
    approver_1: ActorId,
    approver_2: ActorId,
    cfo: ActorId,
}

impl Ids {
    fn standard() -> Res<Self> {
        Ok(Self {
            org: OrgId::from_parts(1, 0, 1),
            cid: PaymentId::from_parts(1, 0, 9),
            acc: PaymentId::from_parts(1, 0, 1),
            imp: PrefixedUlid::from_parts("imp", 1, 0, 1)?,
            gl: AccountId::from_parts(1, 0, 1),
            payee: PartyId::from_parts(1, 0, 1),
            dir: PrefixedUlid::from_parts("dir", 1, 0, 1)?,
            art: PrefixedUlid::from_parts("art", 1, 0, 1)?,
            lim: PrefixedUlid::from_parts("lim", 1, 0, 1)?,
            initiator: ActorId::from_parts(1, 0, 1),
            approver_1: ActorId::from_parts(1, 0, 2),
            approver_2: ActorId::from_parts(1, 0, 3),
            cfo: ActorId::from_parts(1, 0, 4),
        })
    }
}

fn open_host(path: &Path) -> Res<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &DB_KEY.into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn make_ctx(org: &OrgId, actor: &ActorId, role: &str) -> Res<TenantCtx> {
    Ok(serde_json::from_value(json!({
        "tenantId": TENANT,
        "orgId": org,
        "actorId": actor,
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": role,
        "policyEpoch": 7,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?)
}

fn make_auth(principal: &ActorId) -> ApprovalContext {
    ApprovalContext {
        principal: principal.clone(),
        mode: SodGovernanceMode::ControlledMatrix,
        engine: AdaptiveSodEngine::default(),
        prior_step: None,
        payroll_preparers: BTreeMap::new(),
        mfa_verified: true,
        match_threshold: None,
    }
}

fn write_payee_evidence(dir: &Path, ids: &Ids) -> Res {
    let folder = dir.join(ids.org.as_str()).join(ids.payee.as_str());
    std::fs::create_dir_all(&folder)?;
    let dest = json!({"account": PAYEE_ACC20, "bic": "044525225"});
    let body = json!({
        "orgId": ids.org,
        "payeeId": ids.payee,
        "paymentDate": DAY,
        "observedAtMs": 1,
        "validUntilMs": 4_000_000_000_000_i64,
        "accountBlocked": false,
        "redRisk": false,
        "npdStatus": "NOT_APPLICABLE",
        "activeInn": INN,
        "activeBic": "044525225",
        "owned": dest,
        "registered": dest
    });
    std::fs::write(folder.join(format!("{DAY}.json")), body.to_string())?;
    Ok(())
}

fn order_form(req_id: &PaymentId, amount_minor: i64, currency: &str) -> Value {
    json!({
        "kind": "COMMERCIAL",
        "orderId": req_id,
        "documentNumber": "1",
        "documentDate": DAY,
        "payerAccount20": PAYER_ACC20,
        "payeeAccount20": PAYEE_ACC20,
        "payeeBik9": "044525225",
        "payeeInn": INN,
        "payeeName": "Vendor LLC",
        "amount": {"minor": amount_minor.to_string(), "currency": currency},
        "vatCode": "NONE",
        "purpose": "Approved budget payment",
        "priority58n": 5
    })
}

#[derive(Clone)]
struct LimitSeed {
    limit_minor: i64,
    reserved_minor: i64,
    consumed_minor: i64,
    policy: &'static str,
    split_status: &'static str,
    req_reserved: i64,
    exec_reserved: i64,
    executed: i64,
}

async fn setup_db(
    path: &Path,
    preflight_dir: &Path,
    ids: &Ids,
    lim: &LimitSeed,
) -> Res<SqliteLifecycleHost> {
    write_payee_evidence(preflight_dir, ids)?;
    let host = open_host(path)?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    for spec in baseline_table_specs() {
        conn.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    tax::migrate(conn).map_err(|e| format!("tax::migrate: {e}"))?;
    let ddl_0018 = budget_version_tables::upgrade_sql(false)?;
    conn.execute_batch(&ddl_0018)?;

    let settings = json!({"bankLedgerAccounts": {ids.acc.as_str(): ids.gl.as_str()}}).to_string();
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
         VALUES(?1,?2,1,'Org A','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
        params![ids.org.as_str(), TENANT, settings],
    )?;
    conn.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    conn.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES(?1,'USD','840',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 2)?.as_str()],
    )?;
    conn.execute(
        "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'51','active','RUB','2026-01-01')",
        params![ids.gl.as_str(), ids.org.as_str()],
    )?;
    conn.execute(
        "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
         VALUES(?1,?2,1,'LEGAL_ENTITY','Vendor LLC','vendor llc','{}',1,0,'/')",
        params![ids.org.as_str(), ids.payee.as_str()],
    )?;
    conn.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref)
         VALUES(?1,?2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
        params![ids.org.as_str(), ids.cid.as_str()],
    )?;
    conn.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
         VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![
            ids.org.as_str(),
            ids.acc.as_str(),
            ids.cid.as_str(),
            PAYER_ACC20
        ],
    )?;
    conn.execute(
        "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
         VALUES(?1,?2,?3,?4,?5,?5)",
        params![ids.org.as_str(), ids.imp.as_str(), ids.acc.as_str(), "a".repeat(64), DAY],
    )?;
    conn.execute(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES(?1,?2,1,'Main','main',1,'/')",
        params![ids.org.as_str(), ids.dir.as_str()],
    )?;
    conn.execute(
        "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
         VALUES(?1,?2,1,'Operations','operations',1,'/',0,'CF_OP','DEDUCTIBLE_100')",
        params![ids.org.as_str(), ids.art.as_str()],
    )?;
    conn.execute(
        "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
         VALUES(?1,?2,'RUB',?3,?4,?5,?6)",
        params![
            ids.org.as_str(),
            ids.lim.as_str(),
            lim.limit_minor,
            lim.reserved_minor,
            lim.consumed_minor,
            lim.policy,
        ],
    )?;
    conn.execute(
        "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
         VALUES(?1,?2,?3,?4,'2026-12')",
        params![
            ids.org.as_str(),
            ids.lim.as_str(),
            ids.dir.as_str(),
            ids.art.as_str()
        ],
    )?;
    if lim.split_status == "VERIFIED" {
        conn.execute(
            "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
             VALUES(?1,?2,'RUB',1,NULL,NULL,?3,?4,?5,NULL,'VERIFIED',1000)
             ON CONFLICT(org_id,id) DO UPDATE SET
               split_status='VERIFIED',
               request_reserved_minor=excluded.request_reserved_minor,
               execution_reserved_minor=excluded.execution_reserved_minor,
               executed_minor=excluded.executed_minor,
               legacy_unsplit_reserved_minor=NULL,
               updated_at_ms=1000",
            params![
                ids.lim.as_str(),
                ids.org.as_str(),
                lim.req_reserved,
                lim.exec_reserved,
                lim.executed,
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
             VALUES(?1,?2,'RUB',1,NULL,NULL,NULL,NULL,NULL,?3,'UNSPLIT_LEGACY_HOLD',1000)
             ON CONFLICT(org_id,id) DO UPDATE SET
               split_status='UNSPLIT_LEGACY_HOLD',
               request_reserved_minor=NULL,
               execution_reserved_minor=NULL,
               executed_minor=NULL,
               legacy_unsplit_reserved_minor=excluded.legacy_unsplit_reserved_minor,
               updated_at_ms=1000",
            params![ids.lim.as_str(), ids.org.as_str(), lim.reserved_minor],
        )?;
    }
    tx.commit()?;
    Ok(host)
}

async fn seed_request(
    host: &SqliteLifecycleHost,
    ids: &Ids,
    req_id: &PaymentId,
    amount_minor: i64,
    currency: &str,
    state: &str,
) -> Res {
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute(
        "INSERT INTO trs_payment_request(
            org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,
            payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,
            amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,5,1,?10,'{}',0,?11,0)",
        params![
            ids.org.as_str(),
            req_id.as_str(),
            ids.lim.as_str(),
            ids.acc.as_str(),
            ids.payee.as_str(),
            ids.initiator.as_str(),
            PAYEE_ACC20,
            currency,
            DAY,
            amount_minor,
            state,
        ],
    )?;
    let form = order_form(req_id, amount_minor, currency).to_string();
    conn.execute(
        "INSERT INTO trs_payment_instruction(org_id,id,form_jcs) VALUES(?1,?2,?3)",
        params![ids.org.as_str(), req_id.as_str(), form],
    )?;
    tx.commit()?;
    Ok(())
}

async fn exec_cmd(
    host: &SqliteLifecycleHost,
    preflight_dir: &Path,
    principal: &ActorId,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idem: &str,
) -> Result<String, ProblemDetails> {
    let tx = host
        .begin_immediate_write()
        .await
        .map_err(|e| ProblemDetails::from_code("db.err", e.to_string()).with_status(500))?;
    let conn = tx
        .conn()
        .map_err(|e| ProblemDetails::from_code("db.err", e.to_string()).with_status(500))?;
    let mut req_ctx = ctx.clone();
    req_ctx.correlation_id = CommandReceiptId::generate();
    let res = AUTHORIZATION.sync_scope(make_auth(principal), || {
        PREFLIGHT_DIR.sync_scope(preflight_dir.to_path_buf(), || {
            tax::command(conn, &req_ctx, key, payload, idem, NOW_S)
        })
    });
    if res.is_ok() {
        tx.commit()
            .map_err(|e| ProblemDetails::from_code("db.err", e.to_string()).with_status(500))?;
    }
    res
}

async fn read_snapshot(
    host: &SqliteLifecycleHost,
    ids: &Ids,
    req_id: &PaymentId,
) -> Res<(
    i64,
    i64,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    String,
    i64,
    i64,
    i64,
)> {
    let org = ids.org.as_str().to_owned();
    let lim = ids.lim.as_str().to_owned();
    let req = req_id.as_str().to_owned();
    Ok(host
        .with_reader(move |conn: &Connection| {
            let (lim_res, lim_cons): (i64, i64) = conn
                .query_row(
                    "SELECT reserved_minor, consumed_minor FROM trs_bdds_limit WHERE org_id=?1 AND id=?2",
                    params![&org, &lim],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let (c_req, c_exec, c_done): (Option<i64>, Option<i64>, Option<i64>) = conn
                .query_row(
                    "SELECT request_reserved_minor, execution_reserved_minor, executed_minor FROM trs_budget_counter WHERE org_id=?1 AND id=?2",
                    params![&org, &lim],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let (state, paid): (String, i64) = conn
                .query_row(
                    "SELECT state, paid_minor FROM trs_payment_request WHERE org_id=?1 AND id=?2",
                    params![&org, &req],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let orders: i64 = conn
                .query_row(
                    "SELECT count(*) FROM bnk_payment_order_58n WHERE org_id=?1",
                    params![&org],
                    |r| r.get(0),
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let jobs: i64 = conn
                .query_row(
                    "SELECT count(*) FROM bnk_sync_job WHERE org_id=?1",
                    params![&org],
                    |r| r.get(0),
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            Ok((lim_res, lim_cons, c_req, c_exec, c_done, state, paid, orders, jobs))
        })
        .await?)
}

fn approve_payload(req_id: &PaymentId, amount_minor: i64, currency: &str) -> Value {
    json!({
        "id": req_id,
        "amount": {"minor": amount_minor.to_string(), "currency": currency},
        "bankAccount": PAYEE_ACC20,
        "resourceId": req_id,
    })
}

#[tokio::test]
async fn signal_approval_overrun_reopen_and_counter_gap_check() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("signal.sqlite");
    let preflight = dir.path().join("preflight");
    let ids = Ids::standard()?;
    let req_id = PaymentId::from_parts(1, 0, 1);
    let seed = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 9_000_000,
        consumed_minor: 0,
        policy: "SIGNAL",
        split_status: "VERIFIED",
        req_reserved: 9_000_000,
        exec_reserved: 0,
        executed: 0,
    };
    let host = setup_db(&db_path, &preflight, &ids, &seed).await?;
    seed_request(&host, &ids, &req_id, 2_000_000, "RUB", "DRAFT").await?;

    let ctx = make_ctx(&ids.org, &ids.approver_1, "cfo")?;
    let payload = approve_payload(&req_id, 2_000_000, "RUB");
    let out: Value = serde_json::from_str(
        &exec_cmd(
            &host,
            &preflight,
            &ids.approver_1,
            &ctx,
            APPROVE,
            &payload,
            "z130-1",
        )
        .await?,
    )?;
    assert_eq!(out["status"], "APPROVED_IN_CALENDAR");
    assert_eq!(out["availableBefore"]["minor"], "1000000");
    assert_eq!(out["overAmount"]["minor"], "1000000");
    assert_eq!(out["reservedBefore"]["minor"], "9000000");
    assert_eq!(out["reservedAfter"]["minor"], "11000000");
    assert_eq!(out["overBudget"], true);
    assert_eq!(out["warning"], "budget_overrun_signalled");
    assert_eq!(out["order"], "draft");
    assert_eq!(out["payment"], "unconfirmed");

    // Close and reopen real SqliteLifecycleHost to measure recovery.
    drop(host);
    let t0 = Instant::now();
    let host = open_host(&db_path)?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let snap = read_snapshot(&host, &ids, &req_id).await?;
    assert_eq!(snap.0, 11_000_000); // trs_bdds_limit.reserved_minor
    assert_eq!(snap.1, 0); // trs_bdds_limit.consumed_minor
    assert_eq!(snap.5, "APPROVED_IN_CALENDAR");
    assert_eq!(snap.6, 0); // paid_minor
    assert_eq!(snap.7, 1); // 1 DRAFT order
    assert_eq!(snap.8, 0); // 0 sync jobs
    // Live discrepancy observed without changing product code: approve() updates
    // trs_bdds_limit.reserved_minor to 11_000_000 but does not update trs_budget_counter.
    eprintln!(
        "SIGNAL recovery_secs={recovery_secs:.6} bdds_reserved={} counter_req_reserved={:?} orders={} jobs={}",
        snap.0, snap.2, snap.7, snap.8
    );

    // Second approve after reopen must be rejected as no longer pending (no duplicate order).
    let retry_ctx = make_ctx(&ids.org, &ids.approver_1, "cfo")?;
    let err = exec_cmd(
        &host,
        &preflight,
        &ids.approver_1,
        &retry_ctx,
        APPROVE,
        &payload,
        "z130-2",
    )
    .await
    .err()
    .ok_or("expected second approve to fail")?;
    assert_eq!(err.status, 422);
    let snap2 = read_snapshot(&host, &ids, &req_id).await?;
    assert_eq!(snap2, snap);
    Ok(())
}

#[tokio::test]
async fn blocking_escalate_keeps_reserve_and_rejects_with_reason() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("escalate.sqlite");
    let preflight = dir.path().join("preflight");
    let ids = Ids::standard()?;
    let req_id = PaymentId::from_parts(1, 0, 2);
    let seed = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 9_000_000,
        consumed_minor: 0,
        policy: "BLOCKING_ESCALATE",
        split_status: "VERIFIED",
        req_reserved: 9_000_000,
        exec_reserved: 0,
        executed: 0,
    };
    let host = setup_db(&db_path, &preflight, &ids, &seed).await?;
    seed_request(&host, &ids, &req_id, 2_000_000, "RUB", "DRAFT").await?;

    let approver_ctx = make_ctx(&ids.org, &ids.approver_1, "cfo")?;
    let payload = approve_payload(&req_id, 2_000_000, "RUB");
    let out: Value = serde_json::from_str(
        &exec_cmd(
            &host,
            &preflight,
            &ids.approver_1,
            &approver_ctx,
            APPROVE,
            &payload,
            "z131-1",
        )
        .await?,
    )?;
    assert_eq!(out["status"], "ESCALATED_CFO");
    assert_eq!(out["overAmount"]["minor"], "1000000");
    assert_eq!(out["reservedBefore"]["minor"], "9000000");
    assert_eq!(out["reservedAfter"]["minor"], "9000000");
    assert_eq!(out["nextApproverRole"], "cfo");
    assert!(out["order"].is_null());

    // Repeat approve stays ESCALATED_CFO with 0 reserve change and 0 orders.
    let rep: Value = serde_json::from_str(
        &exec_cmd(
            &host,
            &preflight,
            &ids.approver_1,
            &approver_ctx,
            APPROVE,
            &payload,
            "z131-2",
        )
        .await?,
    )?;
    assert_eq!(rep["status"], "ESCALATED_CFO");
    assert_eq!(rep["reservedAfter"]["minor"], "9000000");
    let wait_snap = read_snapshot(&host, &ids, &req_id).await?;
    assert_eq!(
        (wait_snap.0, wait_snap.2, wait_snap.7, wait_snap.8),
        (9_000_000, Some(9_000_000), 0, 0)
    );

    // Reject by CFO with reason; reserve stays 9_000_000, 0 orders, 0 sync jobs.
    let cfo_ctx = make_ctx(&ids.org, &ids.cfo, "cfo")?;
    let reject_payload = json!({
        "id": req_id,
        "attemptKey": "z131-reject-1",
        "reason": "over_limit_denied"
    });
    let rej: Value = serde_json::from_str(
        &exec_cmd(
            &host,
            &preflight,
            &ids.cfo,
            &cfo_ctx,
            ESCALATION_REJECT,
            &reject_payload,
            "z131-rej",
        )
        .await?,
    )?;
    assert_eq!(rej["status"], "CANCELLED");
    assert_eq!(rej["reason"], "over_limit_denied");
    assert_eq!(rej["reservedDelta"]["minor"], "0");
    assert_eq!(rej["reservedAfter"]["minor"], "9000000");
    assert!(rej["order"].is_null());

    // Reopen and verify idempotent replay of reject with same attemptKey.
    drop(host);
    let t0 = Instant::now();
    let host = open_host(&db_path)?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let final_snap = read_snapshot(&host, &ids, &req_id).await?;
    assert_eq!(
        (
            final_snap.0,
            final_snap.2,
            final_snap.5.as_str(),
            final_snap.7,
            final_snap.8
        ),
        (9_000_000, Some(9_000_000), "CANCELLED", 0, 0)
    );
    let replay: Value = serde_json::from_str(
        &exec_cmd(
            &host,
            &preflight,
            &ids.cfo,
            &cfo_ctx,
            ESCALATION_REJECT,
            &reject_payload,
            "z131-rej-2",
        )
        .await?,
    )?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["reason"], "over_limit_denied");
    eprintln!(
        "ESCALATE recovery_secs={recovery_secs:.6} bdds_reserved={} counter_req_reserved={:?} state={} orders={}",
        final_snap.0, final_snap.2, final_snap.5, final_snap.7
    );
    Ok(())
}

#[tokio::test]
async fn concurrent_boundary_currency_mismatch_and_uncommitted_rollback() -> Res {
    let dir = tempfile::tempdir()?;
    let preflight = dir.path().join("preflight");
    let ids = Ids::standard()?;
    let seed = LimitSeed {
        limit_minor: 1_000_000,
        reserved_minor: 0,
        consumed_minor: 0,
        policy: "BLOCKING_ESCALATE",
        split_status: "VERIFIED",
        req_reserved: 0,
        exec_reserved: 0,
        executed: 0,
    };

    // 1. Concurrent boundary reservation on one real SqliteLifecycleHost.
    let db_conc = dir.path().join("concurrent.sqlite");
    let host = Arc::new(setup_db(&db_conc, &preflight, &ids, &seed).await?);
    let req_1 = PaymentId::from_parts(1, 0, 11);
    let req_2 = PaymentId::from_parts(1, 0, 12);
    seed_request(&host, &ids, &req_1, 1_000_000, "RUB", "DRAFT").await?;
    seed_request(&host, &ids, &req_2, 1_000_000, "RUB", "DRAFT").await?;

    let barrier = Arc::new(Barrier::new(2));
    let spawn_one = |h: Arc<SqliteLifecycleHost>,
                     pf: std::path::PathBuf,
                     b: Arc<Barrier>,
                     org: OrgId,
                     actor: ActorId,
                     req: PaymentId,
                     idem: &'static str| {
        tokio::spawn(async move {
            let ctx = make_ctx(&org, &actor, "cfo")?;
            let payload = approve_payload(&req, 1_000_000, "RUB");
            b.wait().await;
            let raw = exec_cmd(&h, &pf, &actor, &ctx, APPROVE, &payload, idem).await?;
            let v: Value = serde_json::from_str(&raw)?;
            Ok::<String, Box<dyn std::error::Error + Send + Sync>>(
                v["status"].as_str().unwrap_or_default().to_owned(),
            )
        })
    };
    let t1 = spawn_one(
        Arc::clone(&host),
        preflight.clone(),
        Arc::clone(&barrier),
        ids.org.clone(),
        ids.approver_1.clone(),
        req_1.clone(),
        "z135-1",
    );
    let t2 = spawn_one(
        Arc::clone(&host),
        preflight.clone(),
        Arc::clone(&barrier),
        ids.org.clone(),
        ids.approver_2.clone(),
        req_2.clone(),
        "z135-2",
    );
    let mut outcomes = vec![t1.await??, t2.await??];
    outcomes.sort();
    assert_eq!(outcomes, vec!["APPROVED_IN_CALENDAR", "ESCALATED_CFO"]);
    drop(host);
    let t0 = Instant::now();
    let host = open_host(&db_conc)?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let s1 = read_snapshot(&host, &ids, &req_1).await?;
    assert_eq!((s1.0, s1.7, s1.8), (1_000_000, 1, 0));

    // 2. Currency mismatch (RUB -> USD) rejected cleanly with zero mutation.
    let db_usd = dir.path().join("usd.sqlite");
    let host_usd = setup_db(&db_usd, &preflight, &ids, &seed).await?;
    let req_usd = PaymentId::from_parts(1, 0, 13);
    seed_request(&host_usd, &ids, &req_usd, 1_000_000, "RUB", "DRAFT").await?;
    let ctx_usd = make_ctx(&ids.org, &ids.approver_1, "cfo")?;
    let usd_err = exec_cmd(
        &host_usd,
        &preflight,
        &ids.approver_1,
        &ctx_usd,
        APPROVE,
        &approve_payload(&req_usd, 1_000_000, "USD"),
        "z135-usd",
    )
    .await
    .err()
    .ok_or("expected RUB->USD mismatch rejection")?;
    assert_eq!(usd_err.status, 422);
    let usd_snap = read_snapshot(&host_usd, &ids, &req_usd).await?;
    assert_eq!(
        (usd_snap.0, usd_snap.2, usd_snap.5.as_str(), usd_snap.7),
        (0, Some(0), "DRAFT", 0)
    );

    // 3. Drop transaction mid-write (after approve executes inside tx, before commit).
    let db_rb = dir.path().join("rollback.sqlite");
    let host_rb = setup_db(&db_rb, &preflight, &ids, &seed).await?;
    let req_rb = PaymentId::from_parts(1, 0, 14);
    seed_request(&host_rb, &ids, &req_rb, 1_000_000, "RUB", "DRAFT").await?;
    {
        let tx = host_rb.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let res = AUTHORIZATION.sync_scope(make_auth(&ids.approver_1), || {
            PREFLIGHT_DIR.sync_scope(preflight.clone(), || {
                tax::command(
                    conn,
                    &ctx_usd,
                    APPROVE,
                    &approve_payload(&req_rb, 1_000_000, "RUB"),
                    "z135-rb",
                    NOW_S,
                )
            })
        })?;
        assert!(res.contains("APPROVED_IN_CALENDAR"));
        // Intentionally drop tx without commit to simulate crash before commit.
    }
    drop(host_rb);
    let host_rb = open_host(&db_rb)?;
    let rb_snap = read_snapshot(&host_rb, &ids, &req_rb).await?;
    assert_eq!(
        (rb_snap.0, rb_snap.2, rb_snap.5.as_str(), rb_snap.7),
        (0, Some(0), "DRAFT", 0)
    );
    eprintln!(
        "CONCURRENT recovery_secs={recovery_secs:.6} outcomes={outcomes:?} bdds_reserved={} counter_req_reserved={:?} orders={} usd_status={} rb_reserved={}",
        s1.0, s1.2, s1.7, usd_err.status, rb_snap.0
    );
    Ok(())
}

#[tokio::test]
async fn dual_register_settlement_replay_and_pending_hold_rejection() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("settle.sqlite");
    let preflight = dir.path().join("preflight");
    let ids = Ids::standard()?;
    let req_id = PaymentId::from_parts(1, 0, 21);
    let tx_settled = PrefixedUlid::from_parts("txn", 1, 0, 1)?;
    let tx_pending = PrefixedUlid::from_parts("txn", 1, 0, 2)?;
    let seed = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 11_000_000,
        consumed_minor: 6_000_000,
        policy: "SIGNAL",
        split_status: "VERIFIED",
        req_reserved: 11_000_000,
        exec_reserved: 3_000_000,
        executed: 6_000_000,
    };
    let host = setup_db(&db_path, &preflight, &ids, &seed).await?;
    seed_request(
        &host,
        &ids,
        &req_id,
        2_000_000,
        "RUB",
        "APPROVED_IN_CALENDAR",
    )
    .await?;
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let form = order_form(&req_id, 2_000_000, "RUB").to_string();
        conn.execute(
            "INSERT INTO bnk_payment_order_58n(
                org_id,id,account_id,payee_party_id,order_kind,document_number,document_date,
                amount_minor,currency_code,state,external_draft_id,bank_signoff_url,purpose_24,payee_account,payee_bic,
                payer_status_101,payer_kpp_102,payee_kpp_103,kbk_104,municipality_105,uin_22,order_jcs
             ) VALUES(?1,?2,?3,?4,'COMMERCIAL','1',?5,2000000,'RUB','EXPORTED_FOR_HUMAN_SIGN_IN_BANK','ext-q-1','https://bank.example/sign/ext-q-1','Approved budget payment',?6,'044525225',NULL,NULL,NULL,NULL,NULL,NULL,?7)",
            params![ids.org.as_str(), req_id.as_str(), ids.acc.as_str(), ids.payee.as_str(), DAY, PAYEE_ACC20, form],
        )?;
        let fp_s =
            aifina_core::jcs_sha256_hex(&("ext-q-1", 500_000_i64, "Approved budget payment"))?;
        conn.execute(
            "INSERT INTO bnk_statement_tx(
                org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
                provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,
                status,counterparty_name,counterparty_inn,purpose
             ) VALUES(?1,?2,?3,?4,?5,500000,'RUB',0,'ext-q-1',0,?6,0,'slot-q-1','POSTED_SETTLED','Vendor LLC',?7,'Approved budget payment')",
            params![ids.org.as_str(), tx_settled.as_str(), ids.acc.as_str(), ids.imp.as_str(), DAY, fp_s, INN],
        )?;
        let fp_p = aifina_core::jcs_sha256_hex(&("ext-q-2", 500_000_i64, "Pending hold movement"))?;
        conn.execute(
            "INSERT INTO bnk_statement_tx(
                org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
                provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,
                status,counterparty_name,counterparty_inn,purpose
             ) VALUES(?1,?2,?3,?4,?5,500000,'RUB',0,?6,0,?7,1,'slot-q-2','PENDING_HOLD','Vendor LLC',?8,'Pending hold movement')",
            params![ids.org.as_str(), tx_pending.as_str(), ids.acc.as_str(), ids.imp.as_str(), DAY, req_id.as_str(), fp_p, INN],
        )?;
        tx.commit()?;
    }

    let ctx = make_ctx(&ids.org, &ids.approver_1, "chief_accountant")?;
    let settle_ok = json!({"operation": "settle", "id": req_id, "statementId": tx_settled});
    let out: Value = serde_json::from_str(
        &exec_cmd(
            &host,
            &preflight,
            &ids.approver_1,
            &ctx,
            SETTLE,
            &settle_ok,
            "z138-1",
        )
        .await?,
    )?;
    assert_eq!(out["status"], "PARTIALLY_PAID");
    assert_eq!(out["paid"]["minor"], "500000");
    assert_eq!(out["outstanding"]["minor"], "1500000");
    assert_eq!(out["replayed"], false);
    assert_eq!(out["requestReserved"]["minor"], "10500000");
    assert_eq!(out["executionReserved"]["minor"], "2500000");
    assert_eq!(out["executed"]["minor"], "6500000");

    // Reopen real WAL DB and verify balances + idempotent replay.
    drop(host);
    let t0 = Instant::now();
    let host = open_host(&db_path)?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let snap = read_snapshot(&host, &ids, &req_id).await?;
    assert_eq!(
        (
            snap.0,
            snap.1,
            snap.2,
            snap.3,
            snap.4,
            snap.5.as_str(),
            snap.6
        ),
        (
            10_500_000,
            6_500_000,
            Some(10_500_000),
            Some(2_500_000),
            Some(6_500_000),
            "PARTIALLY_PAID",
            500_000
        )
    );

    let replay: Value = serde_json::from_str(
        &exec_cmd(
            &host,
            &preflight,
            &ids.approver_1,
            &ctx,
            SETTLE,
            &settle_ok,
            "z138-replay",
        )
        .await?,
    )?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["requestReserved"]["minor"], "10500000");
    assert_eq!(replay["executionReserved"]["minor"], "2500000");
    assert_eq!(replay["executed"]["minor"], "6500000");

    // Unconfirmed PENDING_HOLD movement must be rejected with zero balance drift.
    let settle_hold = json!({"operation": "settle", "id": req_id, "statementId": tx_pending});
    let hold_err = exec_cmd(
        &host,
        &preflight,
        &ids.approver_1,
        &ctx,
        SETTLE,
        &settle_hold,
        "z138-hold",
    )
    .await
    .err()
    .ok_or("expected PENDING_HOLD rejection")?;
    assert_eq!(hold_err.status, 422);
    let snap_after = read_snapshot(&host, &ids, &req_id).await?;
    assert_eq!(snap_after, snap);
    eprintln!(
        "SETTLE recovery_secs={recovery_secs:.6} bdds=({}, {}) counter=({:?}, {:?}, {:?}) paid={} hold_status={}",
        snap_after.0,
        snap_after.1,
        snap_after.2,
        snap_after.3,
        snap_after.4,
        snap_after.6,
        hold_err.status
    );
    Ok(())
}
