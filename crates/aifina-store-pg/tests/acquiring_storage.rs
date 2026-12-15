//! Real acquiring commands, paired policies, installed constraints and portable columns.
#![forbid(unsafe_code)]
use aifina_core::*;
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue, migration::table_io::MIGRATION_TABLE_DAG,
};
use aifina_store_sqlite::engines::bank::acquiring::{RECONCILE, VIEW};
use aifina_testkit::{TestPg19, document_scenario::Call, vat_scenario::fixtures};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
pub mod support;
use support::metadata_database as database;
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../aifina-api/tests/support/seated_bus.rs"]
mod seated_bus;
const DB: &str = "acquiring";
#[path = "acquiring_storage/seed.rs"]
mod seed;
use seed::*;
const PASSWORD: &str = "StoreTesting#2026!";
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const TABLES: [&str; 5] = [
    "bnk_statement_import",
    "bnk_statement_tx",
    "bnk_acquiring_batch",
    "bnk_acquiring_receipt",
    "bnk_acquiring_slip",
];

fn registry(rows: &str) -> Value {
    let data = format!(
        "settlement_date,slip_id,network_id,gross_minor,fee_minor,currency,is_sbp,evidence_v2\n{rows}"
    );
    json!({"format":"CSV","fileBase64":STANDARD.encode(data)})
}
fn row(id: &str, network: &str, gross: i64, fee: i64, exempt: bool, e: &Value) -> Test<String> {
    Ok(format!(
        "2026-04-13,{id},{network},{gross},{fee},RUB,{exempt},\"{}\"\n",
        canonicalize_jcs_string(e)?.replace('"', "\"\"")
    ))
}
fn transfer() -> Test<Call> {
    let id = "00000000000000000000000000000001";
    let e = json!({"channel":"SBP_NSPK_EXEMPT","namespace":"QRC","operation":"SALE","timestampMs":1775980800000_i64,"operationDate":"2026-04-12"});
    let mut r = receipt(10, "2026-04-12", 8_000_000, 7_968_000, id);
    r["evidenceV2"] = e;
    let file = registry(&row("qr", id, 8_000_000, 32_000, true, &r["evidenceV2"])?);
    Ok(Call::new(
        RECONCILE,
        "transfer",
        json!({"accountId":ACCOUNT,"settlementTxId":statement(2),"file":file,"receipts":[r]}),
    ))
}
async fn writer<'a>(pool: &'a PgPool, c: &TenantCtx) -> Test<TenantTx<'a>> {
    Ok(TenantTx::begin(
        pool,
        TenantTxPrologue::write(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?),
    )
    .await?)
}
const BAD_VAT: &str = "UPDATE bnk_acquiring_batch SET fee_vat_minor=1,fee_net_minor=fee_gross_minor-1 WHERE channel_kind='SBP_NSPK_EXEMPT'";
const BAD_FK: &str = "UPDATE bnk_acquiring_slip SET batch_id='pay_01J00000000000000000000099'";
const BAD_SLIP: &str =
    "UPDATE bnk_acquiring_slip SET fee_vat_minor=1,fee_net_minor=fee_gross_minor-1 WHERE is_sbp";

#[tokio::test]
async fn paired_scope_restart_and_allocation_race() -> Test {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("acquiring", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = journal_host::ctx();
    let mut sibling = journal_host::ctx();
    sibling.tenant_id = c.tenant_id.clone();
    let foreign = journal_host::ctx();
    let contexts = [&c, &sibling, &foreign];
    let admin = journal_host::initialize(pg, &contexts).await?;
    let mut tx = writer(&admin, &c).await?;
    sqlx::query(RUBLE).execute(tx.conn()).await?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    sqlx::raw_sql(AssertSqlSafe(
        fixtures::seed_ru_vat_sql(&c.org_id, &release, true)? + &seed(&c.org_id)?,
    ))
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    history::pg_upgrade(pg, &admin, &c).await?;
    let (pool, _, _) = journal_host::open(pg, &contexts).await?;
    let bus =
        seated_bus::SeatedBus::open(journal_host::placement(&pool, &contexts), &c, true).await?;
    let installer = TenantCtx {
        active_role_id: "org_admin".into(),
        ..c.clone()
    };
    journal_host::command(
        &bus,
        &installer,
        Call::new("tax.install_pack", "install", release.request),
    )
    .await?;
    let start = tokio::sync::Barrier::new(2);
    let send = async || {
        start.wait().await;
        let call = transfer()?;
        Ok::<_, Box<dyn std::error::Error>>(
            bus.dispatch(
                &c,
                CommandEnvelope {
                    command_key: call.key.into(),
                    payload: call.body,
                    idempotency_key: call.idempotency,
                },
            )
            .await?,
        )
    };
    let (left, right) = tokio::join!(send(), send());
    let (a, b) = (left?, right?);
    assert_ne!(a.idempotency_replayed, b.idempotency_replayed);
    assert_eq!(a.cmd_receipt_id, b.cmd_receipt_id);
    assert_eq!(a.data["payout"], money(7_968_000));
    assert_eq!(a.data["status"], "RECONCILED");
    drop(bus);
    pool.close().await;
    let (pool, _, reads) = journal_host::open(pg, &contexts).await?;
    let view =
        journal_host::query(&reads, &c, VIEW, json!({"batchId":a.data["aggregateId"]})).await?;
    assert_eq!(view["feeVat"], money(0));
    assert_eq!(view["grossIncome"], money(8_000_000));
    let wrong = TenantCtx {
        tenant_id: foreign.tenant_id.clone(),
        ..c.clone()
    };
    for (actor, status, code) in [
        (&wrong, 403, "axioma.authz.access_denied"),
        (&sibling, 404, "aifina.resource.not_found"),
    ] {
        let error = reads
            .execute(
                actor,
                QueryRequest {
                    view_key: VIEW.into(),
                    filters: json!({"batchId":a.data["aggregateId"]}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await
            .err()
            .ok_or("foreign read")?;
        assert_eq!((error.status, error.code.as_str()), (status, code));
    }
    for (sql, code) in [(BAD_VAT, "23514"), (BAD_SLIP, "23514"), (BAD_FK, "23503")] {
        let mut tx = writer(&pool, &c).await?;
        let err = sqlx::query(sql)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("constraint accepted")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some(code)
        );
        tx.rollback().await?;
    }
    for actor in [&sibling, &foreign] {
        let mut tx = writer(&pool, actor).await?;
        let err=sqlx::query("INSERT INTO bnk_acquiring_batch(org_id,id,account_id,settlement_date,currency_code,status,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor) VALUES($1,'pay_01J00000000000000000000098',$2,'2026-04-13','RUB','REGISTERED',100,100,0,0,0)")
          .bind(c.org_id.as_str()).bind(ACCOUNT).execute(tx.conn()).await.err().ok_or("foreign write accepted")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
    }
    for table in TABLES {
        let paired:bool=sqlx::query_scalar("SELECT relrowsecurity AND relforcerowsecurity AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid AND NOT polpermissive AND polname='axg_tenant' AND 'axioma_app'::regrole=ANY(polroles)) AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid AND polpermissive AND polname='axg_scope_select' AND 'axioma_app'::regrole=ANY(polroles)) FROM pg_class c WHERE oid=to_regclass($1)").bind(table).fetch_one(&pool).await?;
        assert!(paired, "{table}");
        for (actor, expected) in [
            (&c, if table == "bnk_statement_tx" { 4 } else { 1 }),
            (&sibling, 0),
            (&foreign, 0),
        ] {
            let mut tx = writer(&pool, actor).await?;
            let count: i64 =
                sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                    .fetch_one(tx.conn())
                    .await?;
            assert_eq!(count, expected);
            if expected == 0 && table.starts_with("bnk_acquiring") {
                assert_eq!(
                    sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET id=id")))
                        .execute(tx.conn())
                        .await?
                        .rows_affected(),
                    0
                );
            }
            tx.rollback().await?;
        }
    }
    Ok(())
}

#[macro_use]
#[path = "../../aifina-client-bridge/tests/support/journal_host.rs"]
mod local_host;
#[path = "../../aifina-client-bridge/tests/support/encrypted_connection.rs"]
mod encrypted_connection;
#[path = "acquiring_storage/local.rs"]
mod local;

#[path = "acquiring_storage/history.rs"]
mod history;
