//! Durable bank reservations on PostgreSQL 19 and both deployed connection schemas.
#[path = "support/bank_lease.rs"]
mod bank_lease;
#[path = "support/journal_host.rs"]
mod journal_host;
use pg_session::client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/role_tx.rs"]
mod role_tx;
use aifina_core::TenantCtx;
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket, PgPool,
    PgStoreError, adapters::tax, metadata_database as database, treasury::PgBankStore,
    with_pg_pre_commit_guard,
};
use aifina_store_sqlite::engines::bank::storage::CONNECTIONS;
use aifina_testkit::TestPg19;
use aifina_treasury::sync_worker::*;
use bank_lease::*;
use journal_host::*;
use licensed_bus::*;
use role_tx::role_tx;
use serde_json::json;
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const DB: &str = "bank_leases";

async fn history(pg: &TestPg19, admin: &PgPool, c: &TenantCtx, name: &str, pending: bool) -> Check {
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(admin)
        .await?;
    let dsn = pg.dsn(name, "postgres", "metadata_admin");
    let db = PgPool::connect(&dsn).await?;
    for ddl in [
        include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    ] {
        sqlx::raw_sql(ddl).execute(&db).await?;
    }
    let (base, _) = PG19_SDK_BASELINE_TABLES_RLS_SQL
        .split_once("-- Table: public.bnk_connection")
        .ok_or("baseline")?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "{base}{} COMMIT;",
        predecessor(true, pending)
    )))
    .execute(&db)
    .await?;
    let mut tx = role_tx(&db, c, "postgres", true).await?;
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000001','USD','840',2,'HALF_UP','HALF_UP',1)").execute(tx.conn()).await?;
    sqlx::query("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES($1,$2,1,'History','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')")
        .bind(c.org_id.as_str()).bind(c.tenant_id.as_str()).execute(tx.conn()).await?;
    sqlx::raw_sql(AssertSqlSafe(parents(c.org_id.as_str())))
        .execute(tx.conn())
        .await?;
    if pending {
        sqlx::query("UPDATE bnk_connection SET expires_at_ms=700,refresh_pending=1")
            .execute(tx.conn())
            .await?;
    }
    tx.commit().await?;
    database::apply_dp_ddl(&db).await?;
    database::seed_pg_org_and_accounts(
        &db,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    db.close().await;
    let db = PgPool::connect(&dsn).await?;
    tax::migrate(&db).await?;
    db.close().await;
    let (pool, _, _) = open_in(pg, &[c], name).await?;
    check(&pool, c, pending).await?;
    pool.close().await;
    Ok(())
}

async fn check(pool: &PgPool, c: &TenantCtx, pending: bool) -> Check {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let actual: (i64, i64, i64, i64) = sqlx::query_as(HISTORY)
        .bind(c.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(
        actual,
        if pending {
            (7, 9, 1, 700)
        } else {
            (7, 9, 0, 0)
        }
    );
    let policies:Vec<String>=sqlx::query_scalar("SELECT polname||'/'||polpermissive::text
        FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid='public.bnk_connection'::regclass
        AND c.relrowsecurity AND c.relforcerowsecurity AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY 1")
        .fetch_all(tx.conn()).await?;
    assert_eq!(
        policies,
        [
            "axg_scope_delete/true",
            "axg_scope_insert/true",
            "axg_scope_select/true",
            "axg_scope_update/true",
            "axg_tenant/false"
        ]
    );
    tx.commit().await?;
    for sql in BAD_STATE {
        let mut tx = role_tx(pool, c, "axioma_app", true).await?;
        let err = sqlx::query(sql)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("invalid lease accepted")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("23514"),
            "{err}"
        );
        tx.rollback().await?;
    }
    Ok(())
}

async fn assert_effect(pool: &PgPool, c: &TenantCtx, sql: &'static str) -> Check {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let n: i64 = sqlx::query_scalar(sql)
        .bind(c.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(n, 1);
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
async fn connection_upgrades_fenced_claim_and_journal_after_pool_restart() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let peer = ctx();
    let scopes = [&c, &peer];
    let admin = initialize(pg, &scopes).await?;
    for (name, pending) in [("before_pending", false), ("pending_generation", true)] {
        history(pg, &admin, &c, name, pending).await?;
    }
    let mut tx = role_tx(&admin, &c, "postgres", true).await?;
    sqlx::raw_sql(AssertSqlSafe(parents(c.org_id.as_str())))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let mut saved = String::new();
    for reopened in [false, true] {
        if reopened {
            tax::migrate(&admin).await?;
        }
        let (pool, base, reads) = open(pg, &scopes).await?;
        let router = placement(&pool, &scopes);
        let bus = pg_session::SessionBus::new(base, router.clone())?;
        let store = Arc::new(PgBankStore(router, Arc::new(PerOrgTokenBucket::new())));
        if !reopened {
            check(&pool, &c, false).await?;
            let mut author = c.clone();
            author.active_role_id = "org_admin".into();
            activate_license(&bus, &author, 1).await?;
        }
        let (job, replay) = command(&bus, &c, qr("renew")).await?;
        assert_eq!(replay, reopened);
        if reopened {
            assert_eq!(job, saved);
            assert_effect(&pool, &c, PENDING).await?;
        } else {
            saved = job.to_owned();
            let step = Transition::Claim(qr("renew").idempotency);
            let err = with_pg_pre_commit_guard(
                Arc::new(|| {
                    Box::pin(async { Err(PgStoreError::Backend("bank precommit".into())) })
                }),
                store.apply(&c, step, 1000),
            )
            .await
            .err()
            .ok_or("accepted failed commit")?;
            assert_eq!(
                (err.status, err.code.as_str()),
                (503, "axioma.infra.upstream_unavailable")
            );
            check(&pool, &c, false).await?;
        }
        assert_eq!(
            query(&reads, &c, CONNECTIONS, json!({})).await?,
            json!([{"id":CONN,"provider":"tochka"}])
        );
        let mut other = role_tx(&pool, &peer, "axioma_app", true).await?;
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM bnk_connection")
            .fetch_one(other.conn())
            .await?;
        assert_eq!(n, 0);
        assert_eq!(
            sqlx::query("UPDATE bnk_connection SET refresh_pending=0")
                .execute(other.conn())
                .await?
                .rows_affected(),
            0
        );
        other.commit().await?;
        exercise(store.clone(), &c, &job, reopened).await?;
        assert_effect(&pool, &c, if reopened { ROTATED } else { PENDING }).await?;
        drop((bus, reads, store));
        pool.close().await;
    }
    admin.close().await;
    Ok(())
}
