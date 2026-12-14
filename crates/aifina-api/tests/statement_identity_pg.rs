//! Bank identity, admission and sealed ledger effects through PG19 runtime pools.
#![forbid(unsafe_code)]
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[expect(dead_code, reason = "Shared catalog also checks payment orders")]
#[path = "support/bank_catalog.rs"]
mod bank_catalog;
#[path = "support/bank_database.rs"]
mod bank_database;
#[expect(
    dead_code,
    reason = "Shared bank fixture also supplies payment-order cases"
)]
#[path = "support/bank_day.rs"]
mod bank_day;
#[path = "support/statement_contract.rs"]
mod contract;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/role_tx.rs"]
mod role_tx;
#[expect(dead_code, reason = "Use the isolated signature verifier environment")]
#[path = "support/scenario_bank.rs"]
mod signed_host;
#[path = "support/statement_storage.rs"]
mod storage;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, metadata_database as database, treasury::PgBankStore,
};
use aifina_store_sqlite::engines::bank::{proxyma::deliver, statement::TRANSACTIONS};
use aifina_testkit::{TestPg19, document_scenario::Call};
use bank_catalog::*;
use bank_database::*;
use bank_day::*;
use contract::*;
use journal_host::*;
use licensed_bus::*;
use role_tx::role_tx;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};
use storage::*;

const DB: &str = "statement_identity";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();

async fn persisted(pool: &PgPool, c: &TenantCtx, ids: &mut Option<Vec<String>>) -> Check {
    // The scenario grant is readable by the runtime login. The bank tables
    // use its inherited axioma_app policies, also probed directly in isolation.
    let mut tx = role_tx(pool, c, "aifina_runtime", false).await?;
    let names:Vec<String>=sqlx::query_scalar("SELECT indexrelid::regclass::text FROM pg_index
        WHERE indrelid='bnk_statement_tx'::regclass AND indisvalid AND indisunique AND NOT indisprimary ORDER BY 1").fetch_all(tx.conn()).await?;
    assert_eq!(names, INDEXES);
    let org = c.org_id.as_str();
    let audit: (i64, i64, i64, i64) = sqlx::query_as(AUDIT).bind(org).fetch_one(tx.conn()).await?;
    assert_eq!(audit, (4, 1, 10, 13));
    let legs: Vec<String> = sqlx::query_scalar(POSTED)
        .bind(org)
        .fetch_all(tx.conn())
        .await?;
    assert_eq!(legs, EXPECT);
    let links: Vec<String> = sqlx::query_scalar(LINKS)
        .bind(org)
        .fetch_all(tx.conn())
        .await?;
    assert_eq!(links, EXPECT_LINKS);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(EXPIRED)
            .bind(org)
            .fetch_one(tx.conn())
            .await?,
        1
    );
    identities(
        ids,
        sqlx::query_scalar(IDENTITIES)
            .bind(org)
            .fetch_all(tx.conn())
            .await?,
    );
    tx.commit().await?;
    reject_imports(pool, c).await?;
    for (sql, state) in violations() {
        let mut tx = role_tx(pool, c, "axioma_app", true).await?;
        sqlstate(
            sqlx::query(sql).execute(tx.conn()).await.err().ok_or(sql)?,
            state,
        );
        tx.rollback().await?;
    }
    let mut tx = role_tx(pool, c, "axioma_app", true).await?;
    assert_eq!(
        sqlx::query(MUTABLE)
            .execute(tx.conn())
            .await?
            .rows_affected(),
        2
    );
    tx.rollback().await?;
    Ok(())
}

async fn http(pg: &TestPg19, c: &TenantCtx, id: &str) -> Check {
    use authenticated_http::*;
    let (pool, app) = open_http_host(
        pg,
        DB,
        c,
        placement,
        licensed_bus,
        &[
            ("writer", "chief_accountant"),
            ("auditor", "external_auditor"),
        ],
        |_| {},
    )
    .await?;
    let path = format!("/api/v1/bank/transactions/{id}/categorize");
    for (actor, status, code, kind) in [
        (
            "writer",
            422,
            RESTRICTED,
            "urn:aifina:problem:treasury:earmarked-igk-violation",
        ),
        (
            "auditor",
            403,
            "aifina.auth.permission_denied",
            "urn:axioma:problem:auth:permission-denied",
        ),
    ] {
        let (actual, replay, body) = http_post_as(
            &app,
            actor,
            &path,
            &format!("restricted-statement-{actor}"),
            &json!({}),
        )
        .await?;
        let problem: Value = serde_json::from_slice(&body)?;
        assert_eq!(actual.as_u16(), status, "{problem}");
        assert!(!replay);
        assert_eq!(problem["code"], code);
        assert_eq!(problem["status"], status);
        assert_eq!(problem["type"], kind);
        assert_eq!(body.as_ref(), canonicalize_jcs_bytes(&problem)?);
    }
    drop(app);
    pool.close().await;
    Ok(())
}

async fn rollback(admin: &PgPool, pool: &PgPool, bus: &PgCommandBus, c: &TenantCtx) -> Check {
    sqlx::raw_sql("CREATE FUNCTION fail_import_row() RETURNS trigger LANGUAGE plpgsql AS $$
      BEGIN IF EXISTS(SELECT 1 FROM bnk_statement_tx WHERE org_id=NEW.org_id AND import_id=NEW.import_id)
      THEN RAISE EXCEPTION 'partial import'; END IF; RETURN NEW; END $$;
      CREATE TRIGGER reject_second BEFORE INSERT ON bnk_statement_tx FOR EACH ROW EXECUTE FUNCTION fail_import_row()")
        .execute(admin).await?;
    denied(
        send(bus, c, morning()).await,
        500,
        "aifina.tax.storage_error",
    )?;
    sqlx::raw_sql(
        "DROP TRIGGER reject_second ON bnk_statement_tx; DROP FUNCTION fail_import_row()",
    )
    .execute(admin)
    .await?;
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let effects:(i64,i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM bnk_statement_import),(SELECT count(*) FROM bnk_statement_tx),
        (SELECT count(*) FROM bnk_daily_balance),(SELECT count(*) FROM cmd_receipt WHERE command_type='bank.statements.import_file' AND status='COMPLETED')")
        .fetch_one(tx.conn()).await?;
    assert_eq!(effects, (1, 1, 0, 0));
    tx.commit().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_statement_replay() -> Check {
    if !signed_host::child("routed_statement_replay")? {
        return Ok(());
    }
    let pg = PG
        .get_or_init(|| TestPg19::start("statements", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = c.tenant_id.clone();
    let other = ctx();
    let mut wrong = c.clone();
    wrong.tenant_id = other.tenant_id.clone();
    let contexts = [&c, &sibling, &other];
    let first = initialize(pg, &contexts).await?;
    predecessor(pg, &first, &c).await?;
    for (mode, db) in [(0, DB), (1, "poll_first"), (2, "simultaneous")] {
        let admin = if mode == 0 {
            first.clone()
        } else {
            sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {db}")))
                .execute(&first)
                .await?;
            initialize_in(pg, &contexts, db).await?
        };
        catalog(&admin).await?;
        sqlx::query(CURRENCY).execute(&admin).await?;
        let (mut sql, install, _) = seed(&c.org_id, true)?;
        sql.push_str(&admission(&c, true)?);
        let mut tx = role_tx(&admin, &c, "postgres", true).await?;
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
        tx.commit().await?;
        let mut ids = None;
        let mut saved = None;
        for pass in 0..3 {
            if pass != 0 {
                aifina_store_pg::adapters::tax::migrate(&admin).await?;
                catalog(&admin).await?;
            }
            let (pool, base, q) = if mode == 0 {
                open(pg, &contexts).await?
            } else {
                open_in(pg, &contexts, db).await?
            };
            let router = placement_in(&pool, &contexts, db);
            let bus = licensed_bus(base, router.clone())?;
            let store = PgBankStore(router, Arc::new(PerOrgTokenBucket::new()));
            let write = async |call: Call| -> Check<Receipt> {
                let r = send(&bus, &c, call).await?;
                assert_eq!(r.status_code, 201);
                Ok((r.cmd_receipt_id.to_string(), r.idempotency_replayed))
            };
            let read =
                async |key: &str, v: Value| -> Check<Value> { Ok(query(&q, &c, key, v).await?) };
            let reject =
                async |call: Call, status, code| denied(send(&bus, &c, call).await, status, code);
            if pass == 0 {
                let mut author = c.clone();
                author.active_role_id = "org_admin".into();
                activate_license(&bus, &author, 1).await?;
                command(&bus, &author, install.to_owned()).await?;
                rollback(&admin, &pool, &bus, &c).await?;
                let fetch = async |(call, proxy): Poll| -> Check {
                    let key = call.idempotency.to_owned();
                    write(call).await?;
                    deliver(&store, proxy.as_ref(), &c, &key).await?;
                    Ok(())
                };
                let mut replay =
                    exercise_identity(&c.org_id, mode, write, fetch, read, reject).await?;
                let mut tx = role_tx(&pool, &c, "axioma_app", false).await?;
                assert_eq!(
                    sqlx::query_scalar::<_, i64>(MISSING_CREDIT)
                        .bind(c.org_id.as_str())
                        .fetch_one(tx.conn())
                        .await?,
                    1
                );
                tx.commit().await?;
                replay.finish(&c.org_id, write, read).await?;
                saved = Some(replay);
                let mut tx = role_tx(&pool, &c, "axioma_app", true).await?;
                assert_eq!(
                    sqlx::query(RESTRICT)
                        .bind(c.org_id.as_str())
                        .execute(tx.conn())
                        .await?
                        .rows_affected(),
                    1
                );
                tx.commit().await?;
            } else {
                saved
                    .as_ref()
                    .ok_or("receipts")?
                    .verify(write, read)
                    .await?;
                let mut tx = role_tx(&pool, &c, "axioma_app", false).await?;
                let id: String = sqlx::query_scalar(OVERNIGHT)
                    .bind(c.org_id.as_str())
                    .fetch_one(tx.conn())
                    .await?;
                tx.commit().await?;
                reject(draft("restricted", &json!({"id":id})), 422, RESTRICTED).await?;
                if mode == 0 && pass == 1 {
                    http(pg, &c, &id).await?;
                }
                for call in [file("foreign"), morning()] {
                    denied(
                        send(&bus, &wrong, call).await,
                        403,
                        "axioma.authz.access_denied",
                    )?;
                }
                denied(
                    q.execute(
                        &wrong,
                        QueryRequest {
                            view_key: TRANSACTIONS.into(),
                            filters: json!({}),
                            limit: 1,
                            cursor: None,
                        },
                    )
                    .await,
                    403,
                    "axioma.authz.access_denied",
                )?;
            }
            isolation(&pool, &c, &[&sibling, &other], &COUNTS).await?;
            persisted(&pool, &c, &mut ids).await?;
            drop((bus, q, store));
            pool.close().await;
        }
        if mode != 0 {
            admin.close().await;
        }
    }
    first.close().await;
    Ok(())
}
