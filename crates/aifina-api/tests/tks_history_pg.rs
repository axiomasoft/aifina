//! Populated TKS upgrades under PostgreSQL 19 FORCE RLS.
use aifina_core::TenantCtx;
use aifina_store_pg::{
    self as pg, PgPool, PgStoreError, TenantPrologueCtx, adapters::tax,
    metadata_database as database,
};
use aifina_testkit::{TestPg19, regcloud::historical_rows, tks_history::*};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgConnection};
use std::{sync::OnceLock, time::Duration};
use tokio::{sync::Barrier, time::timeout};
#[expect(
    dead_code,
    reason = "Use the journal tenant context without installing the current baseline"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/tax_predecessor.rs"]
mod predecessor;
#[path = "support/role_tx.rs"]
mod scoped;
use journal_host::ctx;
use predecessor::deny;
use scoped::role_tx;

type TestRes<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DB: &str = "filings";
const APP: &str = "axioma_app";

#[tokio::test]
async fn tks_history_populated_upgrade_and_concurrent_keys() -> TestRes {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = SERVER
        .get_or_init(|| TestPg19::start("filings", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    sqlx::query("CREATE DATABASE missing_authority")
        .execute(&admin)
        .await?;
    admin.close().await;
    for (db, legacy) in [(DB, false), ("missing_authority", true)] {
        Box::pin(run(pg, db, legacy)).await?;
    }
    Ok(())
}

async fn insert(conn: &mut PgConnection, sql: String) -> TestRes {
    assert_eq!(
        sqlx::query(AssertSqlSafe(sql))
            .execute(conn)
            .await?
            .rows_affected(),
        1
    );
    Ok(())
}

async fn run(pg: &TestPg19, db: &str, legacy: bool) -> TestRes {
    let dsn = &pg.dsn(db, "postgres", "metadata_admin");
    let (pool, contexts) = predecessor::seed(dsn).await?;
    let [owner, sibling, _] = &contexts;
    sqlx::query("ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime'")
        .execute(&pool)
        .await?;
    sqlx::raw_sql(pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL)
        .execute(&pool)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(release(true, legacy)?))
        .execute(&pool)
        .await?;
    for c in [owner, sibling] {
        let mut tx = role_tx(&pool, c, APP, true).await?;
        let org = c.org_id.as_str();
        for sql in seed(org) {
            insert(tx.conn(), sql).await?;
        }
        if legacy {
            for sql in graph(org, None, true) {
                insert(tx.conn(), sql).await?;
            }
        }
        tx.commit().await?;
    }
    history(&pool, &contexts, legacy, false).await?;
    for _ in 0..2 {
        tax::migrate(&pool).await?;
        history(&pool, &contexts, true, true).await?;
        if legacy {
            verify(&pool, &contexts, true, false, None).await?;
        }
    }
    if !legacy {
        for c in [owner, sibling] {
            let mut tx = role_tx(&pool, c, APP, true).await?;
            for sql in graph(c.org_id.as_str(), None, false) {
                insert(tx.conn(), sql).await?;
            }
            tx.commit().await?;
        }
    }
    verify(&pool, &contexts, legacy, false, None).await?;
    pool.close().await;
    let pool = PgPool::connect(dsn).await?;
    history(&pool, &contexts, true, true).await?;
    verify(&pool, &contexts, legacy, false, None).await?;
    // Exercise statement guards separately from the application's DML grants.
    sqlx::query("GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT) TO aifina_owner")
        .execute(&pool)
        .await?;
    controls(&pool, &contexts).await?;
    verify(&pool, &contexts, legacy, true, None).await?;
    let winners = race(&pool, owner).await?;
    let mut tx = role_tx(&pool, sibling, APP, true).await?;
    for sql in graph(SIBLING, Some(winners), false) {
        insert(tx.conn(), sql).await?;
    }
    tx.commit().await?;
    verify(&pool, &contexts, legacy, true, Some(winners)).await?;
    pool.close().await;
    let pool = PgPool::connect(dsn).await?;
    history(&pool, &contexts, true, true).await?;
    verify(&pool, &contexts, legacy, true, Some(winners)).await?;
    pool.close().await;
    let (runtime, _, queries) = journal_host::open_in(pg, &[owner, sibling], db).await?;
    for c in [owner, sibling] {
        for (key, expect) in views(c.org_id.as_str(), Some(winners)) {
            assert_eq!(
                journal_host::query(&queries, c, key, json!({})).await?,
                expect
            );
        }
    }
    runtime.close().await;
    Ok(())
}

async fn rows(conn: &mut PgConnection, sql: String) -> TestRes<Vec<String>> {
    Ok(sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_all(conn)
        .await?)
}

async fn history(
    pool: &PgPool,
    contexts: &[TenantCtx; 3],
    present: bool,
    repaired: bool,
) -> TestRes {
    for table in TABLES {
        assert_eq!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(pool)
                .await?,
            present
        );
    }
    let columns: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.columns WHERE table_schema='public'
         AND table_name='ru_tks_demand' AND column_name='fns_authority_code' AND is_nullable='YES'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(columns, i64::from(repaired));
    if present {
        predecessor::catalog(pool, &TABLES, &EDGES).await?;
    }
    for c in &contexts[..2] {
        let mut tx = role_tx(pool, c, APP, false).await?;
        for (sql, expect) in sentinels(c.org_id.as_str()) {
            assert_eq!(rows(tx.conn(), sql).await?, [expect]);
        }
        if c.org_id.as_str() == ORG {
            for (sql, expect) in historical_rows(true) {
                assert_eq!(rows(tx.conn(), sql.to_owned()).await?, expect);
            }
        }
        if present && !repaired {
            for (i, table) in TABLES.iter().enumerate() {
                let sql = format!("SELECT id FROM {table}");
                assert_eq!(rows(tx.conn(), sql).await?, [primary(c.org_id.as_str())[i]]);
            }
        }
        tx.rollback().await?;
    }
    Ok(())
}

async fn verify(
    pool: &PgPool,
    contexts: &[TenantCtx; 3],
    legacy: bool,
    advanced: bool,
    retry: Option<Keys>,
) -> TestRes {
    for c in &contexts[..2] {
        let org = c.org_id.as_str();
        let mut tx = role_tx(pool, c, APP, false).await?;
        for (sql, expect) in expected(org, legacy, advanced, retry) {
            assert_eq!(rows(tx.conn(), sql).await?, expect);
        }
        if advanced {
            for (key, expect) in views(org, retry) {
                let page = tax::query(tx.conn(), c, key, &json!({}), 2000)
                    .await
                    .map_err(|e| e.detail)?;
                assert_eq!(page.data, expect);
            }
        }
        tx.rollback().await?;
    }
    Ok(())
}

async fn controls(pool: &PgPool, contexts: &[TenantCtx; 3]) -> TestRes {
    let [owner, sibling, foreign] = contexts;
    assert!(matches!(
        TenantPrologueCtx::from_verified_tenant_ctx(owner, 0, false),
        Err(PgStoreError::InvalidPrologue(_))
    ));
    for role in [APP, "axioma_ledger_guard"] {
        for c in [owner, sibling, foreign] {
            let mut tx = role_tx(pool, c, role, true).await?;
            assert_eq!(
                sqlx::query_scalar::<_, String>("SELECT current_user::text")
                    .fetch_one(tx.conn())
                    .await?,
                role
            );
            for table in TABLES {
                let sql = format!("SELECT org_id FROM {table} ORDER BY id");
                let visible = rows(tx.conn(), sql).await?;
                if c.org_id == foreign.org_id {
                    assert!(visible.is_empty());
                } else {
                    assert_eq!(visible, [c.org_id.as_str()]);
                }
            }
            for sql in advance(ORG) {
                let n = sqlx::query(AssertSqlSafe(sql))
                    .execute(tx.conn())
                    .await?
                    .rows_affected();
                assert_eq!(n, u64::from(c.org_id == owner.org_id));
            }
            tx.rollback().await?;
        }
    }
    let mut tx = role_tx(pool, owner, APP, true).await?;
    insert(tx.conn(), unsolicited()).await?;
    tx.rollback().await?;
    deny(
        pool,
        owner,
        APP,
        short_authority(),
        "23514",
        "check constraint",
    )
    .await?;
    for (bad, good) in probes() {
        let mut tx = role_tx(pool, owner, APP, true).await?;
        insert(tx.conn(), good.to_owned()).await?;
        tx.rollback().await?;
        for c in [sibling, foreign] {
            deny(pool, c, APP, good.to_owned(), "42501", "row-level security").await?;
        }
        deny(pool, owner, APP, bad, "23503", "foreign key").await?;
    }
    for sql in immutable() {
        deny(
            pool,
            owner,
            APP,
            sql.to_owned(),
            "42501",
            "permission denied",
        )
        .await?;
        deny(
            pool,
            owner,
            "aifina_owner",
            sql,
            "55000",
            "ERR_WORM_IMMUTABLE",
        )
        .await?;
    }
    let mut invalid = ctx();
    invalid.org_id = owner.org_id.to_owned();
    let mut tx = role_tx(pool, owner, APP, true).await?;
    let err = tax::query(tx.conn(), &invalid, "ru.tks.demands", &json!({}), 2000)
        .await
        .err()
        .ok_or("forged tenant")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "axioma.authz.access_denied")
    );
    for org in [ORG, SIBLING] {
        check_package(
            tax::command(
                tx.conn(),
                owner,
                "ru.tks.build_package",
                &package(org),
                "answer",
                2000,
            )
            .await,
            org == ORG,
        );
    }
    tx.rollback().await?;
    for c in [owner, sibling] {
        let mut tx = role_tx(pool, c, APP, true).await?;
        for sql in advance(c.org_id.as_str()) {
            insert(tx.conn(), sql).await?;
        }
        tx.commit().await?;
    }
    let [out, flow, bad] = interrupted();
    let mut tx = role_tx(pool, owner, APP, true).await?;
    insert(tx.conn(), out).await?;
    insert(tx.conn(), flow).await?;
    let err = sqlx::query(AssertSqlSafe(bad))
        .execute(tx.conn())
        .await
        .err()
        .ok_or("foreign flow accepted")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23503")
    );
    tx.rollback().await?;
    Ok(())
}

async fn race(pool: &PgPool, c: &TenantCtx) -> TestRes<Keys> {
    let mut winners = CANDIDATES[0];
    for (index, unique) in [
        "ru_tax_submission_artifact_uq",
        "ru_tks_operator_flow_uq",
        "ru_tks_flow_demand_uq",
        "ru_tks_demand_item_submission_uq",
    ]
    .into_iter()
    .enumerate()
    {
        let barrier = Barrier::new(2);
        let write = async |sql: String| -> TestRes<bool> {
            let mut tx = role_tx(pool, c, APP, true).await?;
            barrier.wait().await;
            match sqlx::query(AssertSqlSafe(sql)).execute(tx.conn()).await {
                Ok(r) => {
                    assert_eq!(r.rows_affected(), 1);
                    tx.commit().await?;
                    Ok(true)
                }
                Err(err) => {
                    let e = err.as_database_error().ok_or("driver failure")?;
                    assert_eq!(e.code().as_deref(), Some("23505"), "{err}");
                    assert_eq!(e.constraint(), Some(unique));
                    tx.rollback().await?;
                    Ok(false)
                }
            }
        };
        let [a, b] = contenders(winners, index);
        let (first, second) = timeout(Duration::from_secs(15), async {
            tokio::try_join!(write(a), write(b))
        })
        .await??;
        assert_ne!(first, second);
        winners[index] = CANDIDATES[usize::from(second)][index];
    }
    Ok(winners)
}
