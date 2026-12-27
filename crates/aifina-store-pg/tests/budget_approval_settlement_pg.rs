//! Real PostgreSQL 19 protocol tests for `aifina-store-pg` treasury approval,
//! escalation rejection, concurrent reservation/rollback, RLS isolation, and
//! dual-counter settlement (with and without forward migration `0018`).
#![forbid(unsafe_code)]

#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;

use aifina_authz::{AdaptiveSodEngine, SodGovernanceMode};
use aifina_core::{
    AccountId, ActorId, ActorKind, CommandReceiptId, OrgId, PartyId, PaymentId, PrefixedUlid,
    ProblemDetails, SessionId, TenantCtx,
};
use aifina_schema_gen::budget_version_tables;
use aifina_store_pg::{PgPool, TenantPrologueCtx, adapters::tax, begin_write_tx};
use aifina_treasury::adapters::sql::treasury_requests::{
    APPROVE, AUTHORIZATION, ApprovalContext, CALENDAR, CREATE, ESCALATION_CANCEL_REPLACE,
    ESCALATION_REJECT, ESCALATION_REREVIEW, HISTORY, LIMITS, MANAGE, PLAN_FACT, PREFLIGHT_DIR,
    PUBLISH, READ, SETTLE,
};
use pg_databases::TestDatabases;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Row};
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Instant};
use support::metadata_database;
use tokio::sync::Barrier;

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT_A: &str = "ten_01J00000000000000000000001";
const TENANT_B: &str = "ten_01J00000000000000000000002";
const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const DAY: &str = "2026-12-21";
const INN: &str = "7727406020";
const PAYER_ACC20: &str = "40702810200000000001";
const PAYEE_ACC20: &str = "40702810500000000002";
const NOW_S: i64 = 1_766_300_000;
const POLICY_EPOCH: u64 = 7;

struct Ids {
    org: OrgId,
    org_b: OrgId,
    cid: PaymentId,
    acc: PaymentId,
    imp: PrefixedUlid,
    gl: AccountId,
    payee: PartyId,
    dir: PrefixedUlid,
    art: PrefixedUlid,
    lim: PrefixedUlid,
    lim_b: PrefixedUlid,
    initiator: ActorId,
    approver_1: ActorId,
    approver_2: ActorId,
    cfo: ActorId,
}

impl Ids {
    fn standard() -> Res<Self> {
        Ok(Self {
            org: ORG_A.parse()?,
            org_b: ORG_B.parse()?,
            cid: PaymentId::from_parts(1, 0, 9),
            acc: PaymentId::from_parts(1, 0, 1),
            imp: PrefixedUlid::from_parts("imp", 1, 0, 1)?,
            gl: AccountId::from_parts(1, 0, 1),
            payee: PartyId::from_parts(1, 0, 1),
            dir: PrefixedUlid::from_parts("dir", 1, 0, 1)?,
            art: PrefixedUlid::from_parts("art", 1, 0, 1)?,
            lim: PrefixedUlid::from_parts("lim", 1, 0, 1)?,
            lim_b: PrefixedUlid::from_parts("lim", 1, 0, 2)?,
            initiator: ActorId::from_parts(1, 0, 1),
            approver_1: ActorId::from_parts(1, 0, 2),
            approver_2: ActorId::from_parts(1, 0, 3),
            cfo: ActorId::from_parts(1, 0, 4),
        })
    }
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

fn scope(org: &str, tenant: &str, actor: &ActorId, role: &str) -> TenantPrologueCtx {
    TenantPrologueCtx {
        org_id: org.into(),
        tenant_id: tenant.into(),
        actor_id: actor.to_string(),
        active_persona: role.into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    }
}

fn make_ctx(org: &OrgId, tenant: &str, actor: &ActorId, role: &str) -> Res<TenantCtx> {
    Ok(TenantCtx {
        org_id: org.clone(),
        tenant_id: tenant.parse()?,
        actor_id: actor.clone(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 9),
        active_role_id: role.into(),
        policy_epoch: POLICY_EPOCH,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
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

fn approve_payload(req_id: &PaymentId, amount_minor: i64, currency: &str) -> Value {
    json!({
        "id": req_id,
        "form": order_form(req_id, amount_minor, currency),
        "amount": {"minor": amount_minor.to_string(), "currency": currency},
        "bankAccount": PAYEE_ACC20,
        "resourceId": req_id,
    })
}

async fn bootstrap_pg(
    db_name: &'static str,
    with_0018: bool,
    ids: &Ids,
    lim: &LimitSeed,
) -> Res<(TestDatabases, String, tempfile::TempDir)> {
    let dir = tempfile::tempdir()?;
    write_payee_evidence(dir.path(), ids)?;
    let pg = TestDatabases::create("budget-approval-pg", db_name, None, async |pool| {
        metadata_database::apply_dp_ddl(pool).await?;
        tax::migrate(pool).await.map_err(|e| e.to_string())?;
        Ok(())
    })
    .await?;
    let admin = pg.superuser(pg.src_db).await?;
    if with_0018 {
        let ddl_0018 = budget_version_tables::upgrade_sql(true)?;
        sqlx::raw_sql(AssertSqlSafe(ddl_0018))
            .execute(&admin)
            .await?;
    }
    metadata_database::seed_pg_org_and_accounts(&admin, TENANT_A, ORG_A, 1, "ACTIVE", false)
        .await?;
    metadata_database::seed_pg_org_and_accounts(&admin, TENANT_B, ORG_B, 1, "ACTIVE", false)
        .await?;
    sqlx::query(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
    )
    .execute(&admin)
    .await?;
    sqlx::query(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES('cur_01J00000000000000000000840','USD','840',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
    )
    .execute(&admin)
    .await?;
    let settings = json!({"bankLedgerAccounts": {ids.acc.as_str(): ids.gl.as_str()}}).to_string();
    admin.close().await;

    let runtime_dsn = pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw");
    let pool = PgPool::connect(&runtime_dsn).await?;
    let mut tx = begin_write_tx(
        &pool,
        &scope(ORG_A, TENANT_A, &ids.initiator, "treasury_approver"),
    )
    .await?;
    sqlx::query("UPDATE core_organization SET settings=$2::jsonb WHERE id=$1")
        .bind(ids.org.as_str())
        .bind(&settings)
        .execute(tx.conn())
        .await?;
    sqlx::query(
        "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on)
         VALUES($1,$2,1,'51','active','RUB','2026-01-01')",
    )
    .bind(ids.gl.as_str())
    .bind(ids.org.as_str())
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
         VALUES($1,$2,1,'LEGAL_ENTITY','Vendor LLC','vendor llc','{}'::jsonb,TRUE,FALSE,'/')",
    )
    .bind(ids.org.as_str())
    .bind(ids.payee.as_str())
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref)
         VALUES($1,$2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
    )
    .bind(ids.org.as_str())
    .bind(ids.cid.as_str())
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
         VALUES($1,$2,$3,$4,'044525225','RUB')",
    )
    .bind(ids.org.as_str())
    .bind(ids.acc.as_str())
    .bind(ids.cid.as_str())
    .bind(PAYER_ACC20)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
         VALUES($1,$2,$3,$4,$5,$5)",
    )
    .bind(ids.org.as_str())
    .bind(ids.imp.as_str())
    .bind(ids.acc.as_str())
    .bind("a".repeat(64))
    .bind(DAY)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES($1,$2,1,'Main','main',TRUE,'/')",
    )
    .bind(ids.org.as_str())
    .bind(ids.dir.as_str())
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
         VALUES($1,$2,1,'Operations','operations',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100')",
    )
    .bind(ids.org.as_str())
    .bind(ids.art.as_str())
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
         VALUES($1,$2,'RUB',$3,$4,$5,$6)",
    )
    .bind(ids.org.as_str())
    .bind(ids.lim.as_str())
    .bind(lim.limit_minor)
    .bind(lim.reserved_minor)
    .bind(lim.consumed_minor)
    .bind(lim.policy)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
         VALUES($1,$2,$3,$4,'2026-12')",
    )
    .bind(ids.org.as_str())
    .bind(ids.lim.as_str())
    .bind(ids.dir.as_str())
    .bind(ids.art.as_str())
    .execute(tx.conn())
    .await?;
    if with_0018 {
        if lim.split_status == "VERIFIED" {
            sqlx::query(
                "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
                 VALUES($1,$2,'RUB',1,NULL,NULL,$3,$4,$5,NULL,'VERIFIED',1000)",
            )
            .bind(ids.lim.as_str())
            .bind(ids.org.as_str())
            .bind(lim.req_reserved)
            .bind(lim.exec_reserved)
            .bind(lim.executed)
            .execute(tx.conn())
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
                 VALUES($1,$2,'RUB',1,NULL,NULL,NULL,NULL,NULL,$3,'UNSPLIT_LEGACY_HOLD',1000)",
            )
            .bind(ids.lim.as_str())
            .bind(ids.org.as_str())
            .bind(lim.reserved_minor)
            .execute(tx.conn())
            .await?;
        }
    }
    tx.commit().await?;

    // Seed an isolated foreign-org budget row under ORG_B for FORCE RLS checks.
    let mut tx_b = begin_write_tx(&pool, &scope(ORG_B, TENANT_B, &ids.approver_1, "cfo")).await?;
    let dir_b = PrefixedUlid::from_parts("dir", 1, 0, 2)?;
    let art_b = PrefixedUlid::from_parts("art", 1, 0, 2)?;
    sqlx::query(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES($1,$2,1,'Main B','main b',TRUE,'/')",
    )
    .bind(ids.org_b.as_str())
    .bind(dir_b.as_str())
    .execute(tx_b.conn())
    .await?;
    sqlx::query(
        "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
         VALUES($1,$2,1,'Ops B','ops b',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100')",
    )
    .bind(ids.org_b.as_str())
    .bind(art_b.as_str())
    .execute(tx_b.conn())
    .await?;
    sqlx::query(
        "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
         VALUES($1,$2,'RUB',5000000,1000000,0,'SIGNAL')",
    )
    .bind(ids.org_b.as_str())
    .bind(ids.lim_b.as_str())
    .execute(tx_b.conn())
    .await?;
    sqlx::query(
        "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
         VALUES($1,$2,$3,$4,'2026-12')",
    )
    .bind(ids.org_b.as_str())
    .bind(ids.lim_b.as_str())
    .bind(dir_b.as_str())
    .bind(art_b.as_str())
    .execute(tx_b.conn())
    .await?;
    if with_0018 {
        sqlx::query(
            "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
             VALUES($1,$2,'RUB',1,NULL,NULL,1000000,0,0,NULL,'VERIFIED',1000)",
        )
        .bind(ids.lim_b.as_str())
        .bind(ids.org_b.as_str())
        .execute(tx_b.conn())
        .await?;
    }
    tx_b.commit().await?;
    pool.close().await;
    Ok((pg, runtime_dsn, dir))
}

async fn assert_force_rls(pool: &PgPool, sc: &TenantPrologueCtx, tables: &[&str]) -> Res {
    let mut tx = begin_write_tx(pool, sc).await?;
    for table in tables {
        let active: bool = sqlx::query_scalar(
            "SELECT relrowsecurity AND relforcerowsecurity AND row_security_active(oid)
             FROM pg_class WHERE oid = $1::regclass",
        )
        .bind(table)
        .fetch_one(tx.conn())
        .await?;
        assert!(active, "FORCE RLS not active for {table}");
    }
    tx.commit().await?;
    Ok(())
}

async fn seed_request(
    pool: &PgPool,
    ids: &Ids,
    req_id: &PaymentId,
    amount_minor: i64,
    currency: &str,
    state: &str,
    with_instruction: bool,
) -> Res {
    let mut tx = begin_write_tx(
        pool,
        &scope(ORG_A, TENANT_A, &ids.initiator, "treasury_approver"),
    )
    .await?;
    sqlx::query(
        "INSERT INTO trs_payment_request(
            org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,
            payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,
            amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold
         ) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,5,1,$10,'{}',0,$11,0)",
    )
    .bind(ids.org.as_str())
    .bind(req_id.as_str())
    .bind(ids.lim.as_str())
    .bind(ids.acc.as_str())
    .bind(ids.payee.as_str())
    .bind(ids.initiator.as_str())
    .bind(PAYEE_ACC20)
    .bind(currency)
    .bind(DAY)
    .bind(amount_minor)
    .bind(state)
    .execute(tx.conn())
    .await?;
    if with_instruction {
        sqlx::query("INSERT INTO trs_payment_instruction(org_id,id,form_jcs) VALUES($1,$2,$3)")
            .bind(ids.org.as_str())
            .bind(req_id.as_str())
            .bind(order_form(req_id, amount_minor, currency).to_string())
            .execute(tx.conn())
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn seed_exported_order_and_stmt(
    pool: &PgPool,
    ids: &Ids,
    req_id: &PaymentId,
    amount_minor: i64,
    stmt_id: &PrefixedUlid,
    debit_minor: i64,
    status: &str,
    mutable: bool,
    ext_id: &str,
) -> Res {
    let mut tx = begin_write_tx(
        pool,
        &scope(ORG_A, TENANT_A, &ids.approver_1, "treasury_approver"),
    )
    .await?;
    sqlx::query(
        "INSERT INTO bnk_payment_order_58n(
            id,org_id,account_id,payee_party_id,order_kind,document_number,document_date,
            amount_minor,currency_code,state,purpose_24,payee_account,payee_bic,
            order_jcs,external_draft_id,bank_signoff_url
         ) VALUES($1,$2,$3,$4,'COMMERCIAL','1',$5,$6,'RUB','EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
                  'Approved budget payment',$7,'044525225',$8,'ext-ord-1','https://bank.local/sign')
         ON CONFLICT (org_id,id) DO NOTHING",
    )
    .bind(req_id.as_str())
    .bind(ids.org.as_str())
    .bind(ids.acc.as_str())
    .bind(ids.payee.as_str())
    .bind(DAY)
    .bind(amount_minor)
    .bind(PAYEE_ACC20)
    .bind(order_form(req_id, amount_minor, "RUB").to_string())
    .execute(tx.conn())
    .await?;
    let fp = format!("{:0>64}", stmt_id.as_str().len());
    sqlx::query(
        "INSERT INTO bnk_statement_tx(
            org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
            provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,
            status,counterparty_name,counterparty_inn,purpose
         ) VALUES($1,$2,$3,$4,$5,$6,'RUB',FALSE,$7,$8,$9,0,$10,$11,'Vendor LLC',$12,'Approved budget payment')",
    )
    .bind(ids.org.as_str())
    .bind(stmt_id.as_str())
    .bind(ids.acc.as_str())
    .bind(ids.imp.as_str())
    .bind(DAY)
    .bind(debit_minor)
    .bind(ext_id)
    .bind(mutable)
    .bind(&fp)
    .bind(stmt_id.as_str())
    .bind(status)
    .bind(INN)
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn exec_cmd(
    pool: &PgPool,
    preflight_dir: &Path,
    principal: &ActorId,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idem: &str,
    commit: bool,
) -> Result<Value, ProblemDetails> {
    let sc = scope(
        ctx.org_id.as_str(),
        ctx.tenant_id.as_str(),
        principal,
        &ctx.active_role_id,
    );
    let mut tx = begin_write_tx(pool, &sc)
        .await
        .map_err(|e| ProblemDetails::from_code("db.err", e.to_string()).with_status(500))?;
    let mut req_ctx = ctx.clone();
    req_ctx.correlation_id = CommandReceiptId::generate();
    let res = AUTHORIZATION
        .scope(
            make_auth(principal),
            PREFLIGHT_DIR.scope(
                preflight_dir.to_path_buf(),
                tax::command(tx.conn(), &req_ctx, key, payload, idem, NOW_S),
            ),
        )
        .await;
    match res {
        Ok(raw) => {
            if commit {
                tx.commit().await.map_err(|e| {
                    ProblemDetails::from_code("db.err", e.to_string()).with_status(500)
                })?;
            } else {
                tx.rollback().await.map_err(|e| {
                    ProblemDetails::from_code("db.err", e.to_string()).with_status(500)
                })?;
            }
            serde_json::from_str(&raw)
                .map_err(|e| ProblemDetails::from_code("json.err", e.to_string()).with_status(500))
        }
        Err(err) => {
            let _ = tx.rollback().await;
            Err(err)
        }
    }
}

async fn exec_query(pool: &PgPool, ctx: &TenantCtx, key: &str, filters: &Value) -> Res<Value> {
    let sc = scope(
        ctx.org_id.as_str(),
        ctx.tenant_id.as_str(),
        &ctx.actor_id,
        &ctx.active_role_id,
    );
    let mut tx = begin_write_tx(pool, &sc).await?;
    let page = tax::query(tx.conn(), ctx, key, filters, NOW_S)
        .await
        .map_err(|e| format!("{key} failed: {} {}", e.status, e.code))?;
    tx.commit().await?;
    Ok(json!(page.data))
}

#[derive(Debug)]
struct Snapshot {
    lim_reserved: i64,
    lim_consumed: i64,
    c_req: Option<i64>,
    c_exec: Option<i64>,
    c_done: Option<i64>,
    state: String,
    paid: i64,
    orders: i64,
    instructions: i64,
    jobs: i64,
    audits: i64,
}

async fn read_snapshot(
    pool: &PgPool,
    ids: &Ids,
    req_id: &PaymentId,
    with_0018: bool,
) -> Res<Snapshot> {
    let mut tx = begin_write_tx(
        pool,
        &scope(ORG_A, TENANT_A, &ids.approver_1, "treasury_approver"),
    )
    .await?;
    let (lim_reserved, lim_consumed): (i64, i64) = sqlx::query_as(
        "SELECT reserved_minor, consumed_minor FROM trs_bdds_limit WHERE org_id=$1 AND id=$2",
    )
    .bind(ids.org.as_str())
    .bind(ids.lim.as_str())
    .fetch_one(tx.conn())
    .await?;
    let (c_req, c_exec, c_done) = if with_0018 {
        let row = sqlx::query(
            "SELECT request_reserved_minor, execution_reserved_minor, executed_minor
             FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
        )
        .bind(ids.org.as_str())
        .bind(ids.lim.as_str())
        .fetch_one(tx.conn())
        .await?;
        (row.get(0), row.get(1), row.get(2))
    } else {
        (None, None, None)
    };
    let (state, paid): (String, i64) = sqlx::query_as(
        "SELECT state, paid_minor FROM trs_payment_request WHERE org_id=$1 AND id=$2",
    )
    .bind(ids.org.as_str())
    .bind(req_id.as_str())
    .fetch_one(tx.conn())
    .await?;
    let orders: i64 =
        sqlx::query_scalar("SELECT count(*) FROM bnk_payment_order_58n WHERE org_id=$1")
            .bind(ids.org.as_str())
            .fetch_one(tx.conn())
            .await?;
    let instructions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM trs_payment_instruction WHERE org_id=$1")
            .bind(ids.org.as_str())
            .fetch_one(tx.conn())
            .await?;
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM bnk_sync_job WHERE org_id=$1")
        .bind(ids.org.as_str())
        .fetch_one(tx.conn())
        .await?;
    let audits: i64 = sqlx::query_scalar("SELECT count(*) FROM sys_audit_record WHERE org_id=$1")
        .bind(ids.org.as_str())
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(Snapshot {
        lim_reserved,
        lim_consumed,
        c_req,
        c_exec,
        c_done,
        state,
        paid,
        orders,
        instructions,
        jobs,
        audits,
    })
}

#[tokio::test]
async fn baseline_routes_and_settle_compat_without_0018() -> Res {
    let ids = Ids::standard()?;
    let lim = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 11_000_000,
        consumed_minor: 6_000_000,
        policy: "SIGNAL",
        split_status: "VERIFIED",
        req_reserved: 11_000_000,
        exec_reserved: 3_000_000,
        executed: 6_000_000,
    };
    let (_pg, dsn, dir) = bootstrap_pg("b42d_baseline_compat", false, &ids, &lim).await?;
    let pool = PgPool::connect(&dsn).await?;
    assert_force_rls(
        &pool,
        &scope(ORG_A, TENANT_A, &ids.approver_1, "treasury_approver"),
        &[
            "trs_bdds_limit",
            "trs_payment_request",
            "trs_payment_instruction",
            "bnk_payment_order_58n",
        ],
    )
    .await?;

    let mut tx = begin_write_tx(
        &pool,
        &scope(ORG_A, TENANT_A, &ids.approver_1, "treasury_approver"),
    )
    .await?;
    let has_counter: bool =
        sqlx::query_scalar("SELECT to_regclass('public.trs_budget_counter') IS NOT NULL")
            .fetch_one(tx.conn())
            .await?;
    tx.commit().await?;
    assert!(!has_counter, "baseline tax::migrate must not install 0018");

    for key in [
        CREATE,
        APPROVE,
        MANAGE,
        PUBLISH,
        ESCALATION_REJECT,
        ESCALATION_REREVIEW,
        ESCALATION_CANCEL_REPLACE,
        SETTLE,
    ] {
        assert!(tax::command_ability(key).is_some(), "missing command {key}");
    }
    for key in [CALENDAR, LIMITS, HISTORY, PLAN_FACT] {
        assert_eq!(tax::query_ability(key), Some(READ), "missing query {key}");
    }

    let req_id = PaymentId::from_parts(1, 0, 10);
    let stmt_id = PrefixedUlid::from_parts("stm", 1, 0, 10)?;
    seed_request(
        &pool,
        &ids,
        &req_id,
        2_000_000,
        "RUB",
        "APPROVED_IN_CALENDAR",
        true,
    )
    .await?;
    seed_exported_order_and_stmt(
        &pool,
        &ids,
        &req_id,
        2_000_000,
        &stmt_id,
        500_000,
        "POSTED_SETTLED",
        false,
        req_id.as_str(),
    )
    .await?;
    let ctx = make_ctx(&ids.org, TENANT_A, &ids.approver_1, "chief_accountant")?;
    let settle_body = json!({"operation": "settle", "id": req_id, "statementId": stmt_id});
    let out = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx,
        SETTLE,
        &settle_body,
        "b42d-base-s1",
        true,
    )
    .await?;
    let before = read_snapshot(&pool, &ids, &req_id, false).await?;
    assert_eq!(
        (before.lim_reserved, before.lim_consumed, before.paid),
        (10_500_000, 6_500_000, 500_000)
    );
    assert_eq!(before.state, "PARTIALLY_PAID");
    pool.close().await;

    let t0 = Instant::now();
    let pool = PgPool::connect(&dsn).await?;
    let replay = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx,
        SETTLE,
        &settle_body,
        "b42d-base-s1",
        true,
    )
    .await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let after = read_snapshot(&pool, &ids, &req_id, false).await?;
    assert_eq!(
        (after.lim_reserved, after.lim_consumed, after.paid),
        (10_500_000, 6_500_000, 500_000)
    );
    assert_eq!(before.orders, after.orders);

    // Check HISTORY and PUBLISH availability on baseline without 0018 using valid payloads.
    let cfo_ctx = make_ctx(&ids.org, TENANT_A, &ids.cfo, "cfo")?;
    let hist = exec_query(&pool, &cfo_ctx, HISTORY, &json!({"limitId": ids.lim})).await;
    let rev_id = PrefixedUlid::from_parts("brv", 1, 0, 1)?;
    let op_id = PrefixedUlid::from_parts("bop", 1, 0, 1)?;
    let pub_res = exec_cmd(
        &pool,
        dir.path(),
        &ids.cfo,
        &cfo_ctx,
        PUBLISH,
        &json!({
            "id": ids.lim,
            "revisionId": rev_id,
            "operationId": op_id,
            "directionId": ids.dir,
            "articleId": ids.art,
            "periodMonth": "2026-12",
            "periodStartDay": "2026-12-01",
            "periodEndDay": "2026-12-31",
            "limit": {"minor": "11000000", "currency": "RUB"},
            "policy": "SIGNAL",
            "basisRef": "baseline-check",
            "expectedRevisionNo": 0,
            "attemptKey": "b42d-base-pub-1",
            "schemaVersion": 1
        }),
        "b42d-base-pub-1",
        true,
    )
    .await;
    println!(
        "BASELINE_NO_0018 policy_epoch={POLICY_EPOCH} has_counter={has_counter} settle_out={out} replay_out={replay} before={before:?} after={after:?} recovery_secs={recovery_secs:.6} history_result={:?} publish_err={:?}",
        hist.err(),
        pub_res.err().map(|e| (e.status, e.code, e.detail))
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn z130_signal_approval_interrupted_replay_and_counter_divergence() -> Res {
    let ids = Ids::standard()?;
    let lim = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 9_000_000,
        consumed_minor: 0,
        policy: "SIGNAL",
        split_status: "VERIFIED",
        req_reserved: 9_000_000,
        exec_reserved: 0,
        executed: 0,
    };
    let (_pg, dsn, dir) = bootstrap_pg("b42d_z130", true, &ids, &lim).await?;
    let pool = PgPool::connect(&dsn).await?;
    let req_id = PaymentId::from_parts(1, 0, 130);
    seed_request(&pool, &ids, &req_id, 2_000_000, "RUB", "DRAFT", false).await?;
    let ctx = make_ctx(&ids.org, TENANT_A, &ids.approver_1, "cfo")?;
    let payload = approve_payload(&req_id, 2_000_000, "RUB");

    // 1. Simulate interrupted commit (rollback before commit).
    let rolled = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx,
        APPROVE,
        &payload,
        "z130-k1",
        false,
    )
    .await?;
    let after_abort = read_snapshot(&pool, &ids, &req_id, true).await?;
    assert_eq!(
        (
            after_abort.lim_reserved,
            after_abort.orders,
            after_abort.instructions,
            after_abort.state.as_str()
        ),
        (9_000_000, 0, 0, "DRAFT")
    );
    assert_eq!(rolled["warning"], "budget_overrun_signalled");

    // 2. Retry after lost reply and commit.
    let approved = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx,
        APPROVE,
        &payload,
        "z130-k1",
        true,
    )
    .await?;
    assert_eq!(approved["availableBefore"]["minor"], "1000000");
    assert_eq!(approved["overAmount"]["minor"], "1000000");
    assert_eq!(approved["reservedAfter"]["minor"], "11000000");
    assert_eq!(approved["overBudget"], true);
    assert_eq!(approved["warning"], "budget_overrun_signalled");
    assert_eq!(approved["order"], "draft");
    assert_eq!(approved["payment"], "unconfirmed");
    let before = read_snapshot(&pool, &ids, &req_id, true).await?;
    assert_eq!(
        (before.lim_reserved, before.orders, before.jobs, before.paid),
        (11_000_000, 1, 0, 0)
    );
    pool.close().await;

    // 3. Reopen and repeat APPROVE + read calendar.
    let t0 = Instant::now();
    let pool = PgPool::connect(&dsn).await?;
    let repeat_err = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx,
        APPROVE,
        &payload,
        "z130-k1",
        true,
    )
    .await
    .err()
    .ok_or("expected non-pending refusal")?;
    let cal = exec_query(&pool, &ctx, CALENDAR, &json!({})).await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let after = read_snapshot(&pool, &ids, &req_id, true).await?;
    assert_eq!(
        (after.lim_reserved, after.orders, after.jobs, after.audits),
        (11_000_000, 1, 0, before.audits)
    );
    assert_eq!(cal.as_array().map(Vec::len), Some(1));
    println!(
        "Z130 policy_epoch={POLICY_EPOCH} repeat_err=({},{}) before={before:?} after={after:?} recovery_secs={recovery_secs:.6} counter_divergence={}",
        repeat_err.status,
        repeat_err.code,
        before.lim_reserved != before.c_req.unwrap_or(-1)
    );
    if before.lim_reserved != before.c_req.unwrap_or(-1) {
        println!(
            "DISCREPANCY_Z130 trs_bdds_limit.reserved_minor={} != trs_budget_counter.request_reserved_minor={:?}",
            before.lim_reserved, before.c_req
        );
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn z131_blocking_escalate_repeat_and_reject_with_reason() -> Res {
    let ids = Ids::standard()?;
    let lim = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 9_000_000,
        consumed_minor: 0,
        policy: "BLOCKING_ESCALATE",
        split_status: "VERIFIED",
        req_reserved: 9_000_000,
        exec_reserved: 0,
        executed: 0,
    };
    let (_pg, dsn, dir) = bootstrap_pg("b42d_z131", true, &ids, &lim).await?;
    let pool = PgPool::connect(&dsn).await?;
    let req_id = PaymentId::from_parts(1, 0, 131);
    seed_request(&pool, &ids, &req_id, 2_000_000, "RUB", "DRAFT", false).await?;
    let approver = make_ctx(&ids.org, TENANT_A, &ids.approver_1, "cfo")?;
    let cfo = make_ctx(&ids.org, TENANT_A, &ids.cfo, "cfo")?;
    let builtin_cfo = make_ctx(&ids.org, TENANT_A, &ids.cfo, "builtin.cfo")?;
    let viewer = make_ctx(&ids.org, TENANT_A, &ids.approver_2, "viewer")?;
    let payload = approve_payload(&req_id, 2_000_000, "RUB");

    let first = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &approver,
        APPROVE,
        &payload,
        "z131-a1",
        true,
    )
    .await?;
    assert_eq!(first["status"], "ESCALATED_CFO");
    assert_eq!(first["overAmount"]["minor"], "1000000");
    assert_eq!(first["nextApproverRole"], "cfo");
    assert_eq!(first["reservedAfter"]["minor"], "9000000");
    assert!(first["order"].is_null());
    let before_repeat = read_snapshot(&pool, &ids, &req_id, true).await?;

    // Repeat APPROVE while escalated.
    let second = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &approver,
        APPROVE,
        &payload,
        "z131-a2",
        true,
    )
    .await?;
    assert_eq!(second["status"], "ESCALATED_CFO");
    let after_repeat = read_snapshot(&pool, &ids, &req_id, true).await?;
    assert_eq!(
        (
            after_repeat.lim_reserved,
            after_repeat.c_req,
            after_repeat.orders
        ),
        (9_000_000, Some(9_000_000), 0)
    );

    // Negative: viewer denied 403, empty reason rejected 422.
    let rej_body = json!({"id": req_id, "reason": "over_limit_denied", "attemptKey": "z131-rej-1"});
    let viewer_err = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_2,
        &viewer,
        ESCALATION_REJECT,
        &rej_body,
        "z131-v1",
        true,
    )
    .await
    .err()
    .ok_or("viewer must be denied")?;
    assert_eq!(viewer_err.status, 403);
    // Probe canonical PersonaId "builtin.cfo" against EscalationService::require_authorized_role.
    let builtin_cfo_res = exec_cmd(
        &pool,
        dir.path(),
        &ids.cfo,
        &builtin_cfo,
        ESCALATION_REJECT,
        &rej_body,
        "z131-bcfo",
        true,
    )
    .await;
    if let Err(ref e) = builtin_cfo_res {
        println!(
            "DISCREPANCY_ROLE_BUILTIN_CFO err=({},{}): {}",
            e.status, e.code, e.detail
        );
    }
    let empty_err = exec_cmd(
        &pool,
        dir.path(),
        &ids.cfo,
        &cfo,
        ESCALATION_REJECT,
        &json!({"id": req_id, "reason": "   ", "attemptKey": "z131-empty"}),
        "z131-empty",
        true,
    )
    .await
    .err()
    .ok_or("empty reason must fail")?;
    assert_eq!(empty_err.status, 422);

    // Reject with reason by CFO, reopen, and replay same attemptKey.
    let rejected = exec_cmd(
        &pool,
        dir.path(),
        &ids.cfo,
        &cfo,
        ESCALATION_REJECT,
        &rej_body,
        "z131-rej-1",
        true,
    )
    .await?;
    assert_eq!(rejected["status"], "CANCELLED");
    assert_eq!(rejected["reason"], "over_limit_denied");
    let before_rej_replay = read_snapshot(&pool, &ids, &req_id, true).await?;
    pool.close().await;

    let t0 = Instant::now();
    let pool = PgPool::connect(&dsn).await?;
    let replayed = exec_cmd(
        &pool,
        dir.path(),
        &ids.cfo,
        &cfo,
        ESCALATION_REJECT,
        &rej_body,
        "z131-rej-1",
        true,
    )
    .await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let after_rej_replay = read_snapshot(&pool, &ids, &req_id, true).await?;
    assert_eq!(replayed["replayed"], true);
    assert_eq!(replayed["reason"], "over_limit_denied");
    assert_eq!(
        (
            after_rej_replay.lim_reserved,
            after_rej_replay.c_req,
            after_rej_replay.orders,
            after_rej_replay.audits
        ),
        (9_000_000, Some(9_000_000), 0, before_rej_replay.audits)
    );
    println!(
        "Z131 policy_epoch={POLICY_EPOCH} before_repeat={before_repeat:?} after_repeat={after_repeat:?} before_rej_replay={before_rej_replay:?} after_rej_replay={after_rej_replay:?} viewer_err={} empty_err={} recovery_secs={recovery_secs:.6}",
        viewer_err.status, empty_err.status
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn z135_concurrent_boundary_currency_mismatch_rollback_and_rls() -> Res {
    let ids = Ids::standard()?;
    let lim = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 9_000_000,
        consumed_minor: 0,
        policy: "BLOCKING_ESCALATE",
        split_status: "VERIFIED",
        req_reserved: 9_000_000,
        exec_reserved: 0,
        executed: 0,
    };
    let (_pg, dsn, dir) = bootstrap_pg("b42d_z135", true, &ids, &lim).await?;
    let pool = PgPool::connect(&dsn).await?;
    let req_1 = PaymentId::from_parts(1, 0, 1351);
    let req_2 = PaymentId::from_parts(1, 0, 1352);
    let req_usd = PaymentId::from_parts(1, 0, 1353);
    let req_rb = PaymentId::from_parts(1, 0, 1354);
    for r in [&req_1, &req_2, &req_rb] {
        seed_request(&pool, &ids, r, 1_000_000, "RUB", "DRAFT", false).await?;
    }
    seed_request(&pool, &ids, &req_usd, 1_000_000, "USD", "DRAFT", false).await?;

    // 1. Two independent approvers concurrently reserve 1_000_000 each with 1_000_000 free.
    let barrier = Arc::new(Barrier::new(2));
    let ctx_1 = make_ctx(&ids.org, TENANT_A, &ids.approver_1, "cfo")?;
    let ctx_2 = make_ctx(&ids.org, TENANT_A, &ids.approver_2, "owner")?;
    let run_one = |p: PgPool,
                   d: std::path::PathBuf,
                   a: ActorId,
                   c: TenantCtx,
                   r: PaymentId,
                   k: &'static str,
                   b: Arc<Barrier>| async move {
        b.wait().await;
        exec_cmd(
            &p,
            &d,
            &a,
            &c,
            APPROVE,
            &approve_payload(&r, 1_000_000, "RUB"),
            k,
            true,
        )
        .await
    };
    let (r1, r2) = tokio::join!(
        run_one(
            pool.clone(),
            dir.path().to_path_buf(),
            ids.approver_1.clone(),
            ctx_1.clone(),
            req_1.clone(),
            "z135-k1",
            barrier.clone()
        ),
        run_one(
            pool.clone(),
            dir.path().to_path_buf(),
            ids.approver_2.clone(),
            ctx_2.clone(),
            req_2.clone(),
            "z135-k2",
            barrier
        ),
    );
    let mut statuses = [r1?.get("status").cloned(), r2?.get("status").cloned()]
        .into_iter()
        .flatten()
        .map(|v| v.as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    statuses.sort();
    assert_eq!(statuses, vec!["APPROVED_IN_CALENDAR", "ESCALATED_CFO"]);
    let after_race = read_snapshot(&pool, &ids, &req_1, true).await?;
    assert_eq!(
        (after_race.lim_reserved, after_race.orders),
        (10_000_000, 1)
    );

    // 2. Currency mismatch RUB vs USD -> refused, 0 partial writes.
    let usd_err = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx_1,
        APPROVE,
        &approve_payload(&req_usd, 1_000_000, "USD"),
        "z135-usd",
        true,
    )
    .await
    .err()
    .ok_or("currency mismatch must fail")?;
    let after_usd = read_snapshot(&pool, &ids, &req_usd, true).await?;
    assert_eq!(
        (
            after_usd.lim_reserved,
            after_usd.orders,
            after_usd.state.as_str()
        ),
        (10_000_000, 1, "DRAFT")
    );

    // 3. Real PG trigger abort on bnk_payment_order_58n insert during APPROVE on a fresh line with 1_000_000 free -> 0 partial writes.
    let lim_rb = PrefixedUlid::from_parts("lim", 1, 0, 1359)?;
    let mut tx_rb = begin_write_tx(&pool, &scope(ORG_A, TENANT_A, &ids.initiator, "cfo")).await?;
    sqlx::query(
        "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
         VALUES($1,$2,'RUB',10000000,9000000,0,'BLOCKING_ESCALATE')",
    )
    .bind(ids.org.as_str())
    .bind(lim_rb.as_str())
    .execute(tx_rb.conn())
    .await?;
    let art_rb = PrefixedUlid::from_parts("art", 1, 0, 1359)?;
    sqlx::query(
        "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
         VALUES($1,$2,1,'Rollback Ops','rollback ops',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100')",
    )
    .bind(ids.org.as_str())
    .bind(art_rb.as_str())
    .execute(tx_rb.conn())
    .await?;
    sqlx::query(
        "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
         VALUES($1,$2,$3,$4,'2026-12')",
    )
    .bind(ids.org.as_str())
    .bind(lim_rb.as_str())
    .bind(ids.dir.as_str())
    .bind(art_rb.as_str())
    .execute(tx_rb.conn())
    .await?;
    sqlx::query(
        "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
         VALUES($1,$2,'RUB',1,NULL,NULL,9000000,0,0,NULL,'VERIFIED',1000)",
    )
    .bind(lim_rb.as_str())
    .bind(ids.org.as_str())
    .execute(tx_rb.conn())
    .await?;
    sqlx::query("UPDATE trs_payment_request SET limit_id=$3 WHERE org_id=$1 AND id=$2")
        .bind(ids.org.as_str())
        .bind(req_rb.as_str())
        .bind(lim_rb.as_str())
        .execute(tx_rb.conn())
        .await?;
    tx_rb.commit().await?;

    let admin = _pg.superuser(_pg.src_db).await?;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION fail_order_insert() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'ERR_SIMULATED_MID_TX_ABORT'; END $$;
         CREATE TRIGGER trg_fail_order_insert BEFORE INSERT ON bnk_payment_order_58n
         FOR EACH ROW EXECUTE FUNCTION fail_order_insert();",
    )
    .execute(&admin)
    .await?;
    let abort_err = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx_1,
        APPROVE,
        &approve_payload(&req_rb, 1_000_000, "RUB"),
        "z135-rb",
        true,
    )
    .await
    .err()
    .ok_or("mid-tx trigger abort must fail")?;
    sqlx::raw_sql(
        "DROP TRIGGER trg_fail_order_insert ON bnk_payment_order_58n;
         DROP FUNCTION fail_order_insert();",
    )
    .execute(&admin)
    .await?;
    admin.close().await;
    let after_rb = read_snapshot(&pool, &ids, &req_rb, true).await?;
    let mut tx_chk = begin_write_tx(&pool, &scope(ORG_A, TENANT_A, &ids.approver_1, "cfo")).await?;
    let (lim_rb_res, c_rb_req): (i64, i64) = sqlx::query_as(
        "SELECT l.reserved_minor, c.request_reserved_minor
         FROM trs_bdds_limit l JOIN trs_budget_counter c ON c.org_id=l.org_id AND c.id=l.id
         WHERE l.org_id=$1 AND l.id=$2",
    )
    .bind(ids.org.as_str())
    .bind(lim_rb.as_str())
    .fetch_one(tx_chk.conn())
    .await?;
    tx_chk.commit().await?;
    assert_eq!((lim_rb_res, c_rb_req), (9_000_000, 9_000_000));
    assert_eq!(
        (
            after_rb.lim_reserved,
            after_rb.orders,
            after_rb.instructions,
            after_rb.state.as_str()
        ),
        (10_000_000, 1, 1, "DRAFT")
    );

    // 4. Cross-org FORCE RLS check under ORG_B.
    let mut tx_b = begin_write_tx(
        &pool,
        &scope(ORG_B, TENANT_B, &ids.approver_1, "treasury_approver"),
    )
    .await?;
    let org_b_sees_a: i64 =
        sqlx::query_scalar("SELECT count(*) FROM trs_budget_counter WHERE org_id=$1")
            .bind(ids.org.as_str())
            .fetch_one(tx_b.conn())
            .await?;
    let org_b_sees_own: i64 =
        sqlx::query_scalar("SELECT count(*) FROM trs_budget_counter WHERE org_id=$1")
            .bind(ids.org_b.as_str())
            .fetch_one(tx_b.conn())
            .await?;
    tx_b.commit().await?;
    assert_eq!((org_b_sees_a, org_b_sees_own), (0, 1));
    let ctx_b = make_ctx(&ids.org_b, TENANT_B, &ids.approver_1, "cfo")?;
    let foreign_approve = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx_b,
        APPROVE,
        &approve_payload(&req_rb, 1_000_000, "RUB"),
        "z135-foreign",
        true,
    )
    .await
    .err()
    .ok_or("foreign org approve must fail")?;
    pool.close().await;

    // 5. Reopen and re-read calendar & limits.
    let t0 = Instant::now();
    let pool = PgPool::connect(&dsn).await?;
    let cal = exec_query(&pool, &ctx_1, CALENDAR, &json!({})).await?;
    let limits = exec_query(&pool, &ctx_1, LIMITS, &json!({})).await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    println!(
        "Z135 policy_epoch={POLICY_EPOCH} statuses={statuses:?} after_race={after_race:?} usd_err=({},{}) abort_err=({},{}) lim_rb_after=({lim_rb_res},{c_rb_req}) after_rb={after_rb:?} org_b_sees_a={org_b_sees_a} org_b_sees_own={org_b_sees_own} foreign_approve=({},{}) cal_len={} limits_len={} recovery_secs={recovery_secs:.6}",
        usd_err.status,
        usd_err.code,
        abort_err.status,
        abort_err.code,
        foreign_approve.status,
        foreign_approve.code,
        cal.as_array().map(Vec::len).unwrap_or(0),
        limits.as_array().map(Vec::len).unwrap_or(0),
    );
    if after_race.lim_reserved != after_race.c_req.unwrap_or(-1) {
        println!(
            "DISCREPANCY_Z135 trs_bdds_limit.reserved_minor={} != trs_budget_counter.request_reserved_minor={:?}",
            after_race.lim_reserved, after_race.c_req
        );
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn z138_dual_counter_settlement_replay_unconfirmed_and_unsplit_hold() -> Res {
    let ids = Ids::standard()?;
    let lim = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 11_000_000,
        consumed_minor: 6_000_000,
        policy: "SIGNAL",
        split_status: "VERIFIED",
        req_reserved: 11_000_000,
        exec_reserved: 3_000_000,
        executed: 6_000_000,
    };
    let (_pg, dsn, dir) = bootstrap_pg("b42d_z138", true, &ids, &lim).await?;
    let pool = PgPool::connect(&dsn).await?;
    let req_id = PaymentId::from_parts(1, 0, 138);
    let stmt_pending = PrefixedUlid::from_parts("stm", 1, 0, 1381)?;
    let stmt_posted = PrefixedUlid::from_parts("stm", 1, 0, 1382)?;
    seed_request(
        &pool,
        &ids,
        &req_id,
        2_000_000,
        "RUB",
        "APPROVED_IN_CALENDAR",
        true,
    )
    .await?;
    seed_exported_order_and_stmt(
        &pool,
        &ids,
        &req_id,
        2_000_000,
        &stmt_pending,
        500_000,
        "PENDING_HOLD",
        true,
        req_id.as_str(),
    )
    .await?;
    seed_exported_order_and_stmt(
        &pool,
        &ids,
        &req_id,
        2_000_000,
        &stmt_posted,
        500_000,
        "POSTED_SETTLED",
        false,
        req_id.as_str(),
    )
    .await?;
    let ctx = make_ctx(&ids.org, TENANT_A, &ids.approver_1, "chief_accountant")?;

    // 1. Unconfirmed PENDING_HOLD movement must NOT settle.
    let pending_err = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx,
        SETTLE,
        &json!({"operation": "settle", "id": req_id, "statementId": stmt_pending}),
        "z138-pend",
        true,
    )
    .await
    .err()
    .ok_or("pending hold must not settle")?;
    let after_pend = read_snapshot(&pool, &ids, &req_id, true).await?;
    assert_eq!(
        (
            after_pend.lim_reserved,
            after_pend.c_req,
            after_pend.c_exec,
            after_pend.c_done,
            after_pend.paid
        ),
        (
            11_000_000,
            Some(11_000_000),
            Some(3_000_000),
            Some(6_000_000),
            0
        )
    );

    // 2. Concurrent settlement of the same posted 500_000 debit applies strictly once.
    let barrier = Arc::new(Barrier::new(2));
    let settle_body = json!({"operation": "settle", "id": req_id, "statementId": stmt_posted});
    let run_settle = |p: PgPool,
                      d: std::path::PathBuf,
                      a: ActorId,
                      c: TenantCtx,
                      body: Value,
                      k: &'static str,
                      b: Arc<Barrier>| async move {
        b.wait().await;
        exec_cmd(&p, &d, &a, &c, SETTLE, &body, k, true).await
    };
    let (s1, s2) = tokio::join!(
        run_settle(
            pool.clone(),
            dir.path().to_path_buf(),
            ids.approver_1.clone(),
            ctx.clone(),
            settle_body.clone(),
            "z138-s1",
            barrier.clone()
        ),
        run_settle(
            pool.clone(),
            dir.path().to_path_buf(),
            ids.approver_1.clone(),
            ctx.clone(),
            settle_body.clone(),
            "z138-s2",
            barrier
        ),
    );
    let (s1, s2) = (s1?, s2?);
    assert!(s1["replayed"] == true || s2["replayed"] == true);
    let before = read_snapshot(&pool, &ids, &req_id, true).await?;
    assert_eq!(
        (
            before.lim_reserved,
            before.lim_consumed,
            before.c_req,
            before.c_exec,
            before.c_done,
            before.paid,
            before.state.as_str()
        ),
        (
            10_500_000,
            6_500_000,
            Some(10_500_000),
            Some(2_500_000),
            Some(6_500_000),
            500_000,
            "PARTIALLY_PAID"
        )
    );
    pool.close().await;

    // 3. Reopen and replay same debit.
    let t0 = Instant::now();
    let pool = PgPool::connect(&dsn).await?;
    let replay = exec_cmd(
        &pool,
        dir.path(),
        &ids.approver_1,
        &ctx,
        SETTLE,
        &settle_body,
        "z138-s1",
        true,
    )
    .await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let after = read_snapshot(&pool, &ids, &req_id, true).await?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["outstanding"]["minor"], "1500000");
    assert_eq!(
        (
            after.lim_reserved,
            after.lim_consumed,
            after.c_req,
            after.c_exec,
            after.c_done,
            after.paid
        ),
        (
            10_500_000,
            6_500_000,
            Some(10_500_000),
            Some(2_500_000),
            Some(6_500_000),
            500_000
        )
    );
    println!(
        "Z138 policy_epoch={POLICY_EPOCH} pending_err=({},{}) s1_replayed={} s2_replayed={} before={before:?} after={after:?} recovery_secs={recovery_secs:.6}",
        pending_err.status, pending_err.code, s1["replayed"], s2["replayed"]
    );
    pool.close().await;

    // 4. Separate UNSPLIT_LEGACY_HOLD line must reject SETTLE with 409 without mutation.
    let mut legacy_ids = Ids::standard()?;
    legacy_ids.lim = PrefixedUlid::from_parts("lim", 1, 0, 99)?;
    let legacy_lim = LimitSeed {
        limit_minor: 10_000_000,
        reserved_minor: 9_000_000,
        consumed_minor: 0,
        policy: "SIGNAL",
        split_status: "UNSPLIT_LEGACY_HOLD",
        req_reserved: 0,
        exec_reserved: 0,
        executed: 0,
    };
    let (_pg2, dsn2, dir2) =
        bootstrap_pg("b42d_z138_legacy", true, &legacy_ids, &legacy_lim).await?;
    let pool2 = PgPool::connect(&dsn2).await?;
    let leg_req = PaymentId::from_parts(1, 0, 139);
    let leg_stmt = PrefixedUlid::from_parts("stm", 1, 0, 1391)?;
    seed_request(
        &pool2,
        &legacy_ids,
        &leg_req,
        2_000_000,
        "RUB",
        "APPROVED_IN_CALENDAR",
        true,
    )
    .await?;
    seed_exported_order_and_stmt(
        &pool2,
        &legacy_ids,
        &leg_req,
        2_000_000,
        &leg_stmt,
        500_000,
        "POSTED_SETTLED",
        false,
        leg_req.as_str(),
    )
    .await?;
    let leg_ctx = make_ctx(
        &legacy_ids.org,
        TENANT_A,
        &legacy_ids.approver_1,
        "chief_accountant",
    )?;
    let leg_err = exec_cmd(
        &pool2,
        dir2.path(),
        &legacy_ids.approver_1,
        &leg_ctx,
        SETTLE,
        &json!({"operation": "settle", "id": leg_req, "statementId": leg_stmt}),
        "z138-leg",
        true,
    )
    .await
    .err()
    .ok_or("legacy hold must fail 409")?;
    assert_eq!(
        (leg_err.status, leg_err.code.as_str()),
        (409, "aifina.treasury.budget_unsplit_legacy_hold")
    );
    let after_leg = read_snapshot(&pool2, &legacy_ids, &leg_req, true).await?;
    assert_eq!((after_leg.lim_reserved, after_leg.paid), (9_000_000, 0));
    println!(
        "Z138_LEGACY_HOLD policy_epoch={POLICY_EPOCH} err=({},{}) after={after_leg:?}",
        leg_err.status, leg_err.code
    );
    pool2.close().await;
    Ok(())
}
