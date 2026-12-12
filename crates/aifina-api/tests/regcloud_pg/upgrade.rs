//! Exercise the populated predecessor without the current baseline or omnibus migrations.
pub(super) use super::predecessor::deny;
use super::{TestRes, predecessor, role_tx};
use aifina_core::{TaxId, TenantCtx};
use aifina_store_pg::{PgPool, PgStoreError, TenantPrologueCtx, adapters::tax};
use aifina_testkit::{TestPg19, regcloud::*, vat_scenario::fixtures::P41_ORG_ID as ORG};
use sqlx::AssertSqlSafe;

const APP: &str = "axioma_app";
const GUARD: &str = "axioma_ledger_guard";

async fn evidence(pool: &PgPool, c: &TenantCtx) -> TestRes {
    let mut tx = role_tx(pool, c, APP, false).await?;
    for (sql, expected) in historical_rows(true) {
        assert_eq!(
            sqlx::query_scalar::<_, String>(sql)
                .fetch_all(tx.conn())
                .await?,
            expected
        );
    }
    tx.rollback().await?;
    Ok(())
}

pub(super) async fn upgrade(server: &TestPg19, admin: &PgPool) -> TestRes {
    sqlx::query("CREATE DATABASE watch_history")
        .execute(admin)
        .await?;
    let dsn = server.dsn("watch_history", "postgres", "metadata_admin");
    let (pool, [owner, sibling, foreign]) = predecessor::seed(&dsn).await?;
    let tables = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_tables WHERE schemaname='public' AND tablename LIKE 'regcloud\\_%'",
        )
    };
    assert_eq!(tables().fetch_one(&pool).await?, 0);
    evidence(&pool, &owner).await?;
    for _ in 0..2 {
        tax::migrate(&pool).await?;
        assert_eq!(tables().fetch_one(&pool).await?, 7);
        evidence(&pool, &owner).await?;
    }
    pool.close().await;
    let pool = PgPool::connect(&dsn).await?;
    evidence(&pool, &owner).await?;
    catalog(&pool).await?;
    // Let the non-bypass owner reach the WORM guards past the admission trigger.
    // This disposable DB grant does not change either runtime role.
    sqlx::query("GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT) TO aifina_owner")
        .execute(&pool)
        .await?;
    matrix(&pool, &owner, &sibling, &foreign).await?;
    pool.close().await;
    Ok(())
}

pub(super) async fn catalog(pool: &PgPool) -> TestRes {
    predecessor::catalog(pool, &TABLES, &EDGES).await
}

async fn matrix(
    pool: &PgPool,
    owner: &TenantCtx,
    sibling: &TenantCtx,
    foreign: &TenantCtx,
) -> TestRes {
    assert!(matches!(
        TenantPrologueCtx::from_verified_tenant_ctx(owner, 0, false),
        Err(PgStoreError::InvalidPrologue(_))
    ));
    let ids = TABLES.map(|_| TaxId::generate());
    let other = TABLES.map(|_| TaxId::generate());
    for (c, keys) in [(owner, &ids), (sibling, &other)] {
        let mut tx = role_tx(pool, c, APP, true).await?;
        for (i, id) in keys.iter().enumerate() {
            let sql = insert(true, i, c.org_id.as_str(), id, &keys[i.saturating_sub(1)]);
            assert_eq!(
                sqlx::query(AssertSqlSafe(sql))
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                1
            );
        }
        tx.commit().await?;
    }
    for (i, table) in TABLES.into_iter().enumerate() {
        let parent = &ids[i.saturating_sub(1)];
        for role in [APP, GUARD] {
            for c in [owner, sibling, foreign] {
                let mut tx = role_tx(pool, c, role, true).await?;
                let user: String = sqlx::query_scalar("SELECT current_user::text")
                    .fetch_one(tx.conn())
                    .await?;
                assert_eq!(user, role);
                let n: i64 = sqlx::query_scalar(AssertSqlSafe(selection(table, ORG, &ids[i])))
                    .fetch_one(tx.conn())
                    .await?;
                assert_eq!(n, i64::from(c.org_id == owner.org_id), "{table} {role}");
                if i == 0 {
                    let updated = sqlx::query(AssertSqlSafe(advance(ORG)))
                        .execute(tx.conn())
                        .await?;
                    assert_eq!(updated.rows_affected(), u64::from(c.org_id == owner.org_id));
                }
                tx.rollback().await?;
                if c.org_id != owner.org_id {
                    let why = if role == GUARD && i > 0 {
                        "permission denied"
                    } else {
                        "row-level security"
                    };
                    deny(
                        pool,
                        c,
                        role,
                        insert(true, i, ORG, &TaxId::generate(), parent),
                        "42501",
                        why,
                    )
                    .await?;
                }
            }
            if i > 0 {
                for sql in changes(table, ORG) {
                    deny(pool, owner, role, sql, "42501", "permission denied").await?;
                }
            }
        }
        if i > 0 {
            // Owner is subject to FORCE RLS and has DML privileges, so even zero rows hit the statement guard.
            for sql in changes(table, ORG) {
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
        }
        if (1..=6).contains(&i) {
            deny(
                pool,
                owner,
                APP,
                insert(true, i, ORG, &TaxId::generate(), &other[i - 1]),
                "23503",
                "foreign key",
            )
            .await?;
        }
    }
    let mut tx = role_tx(pool, owner, APP, true).await?;
    sqlx::query(AssertSqlSafe(advance(ORG)))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let mut tx = role_tx(pool, owner, APP, false).await?;
    let token: String = sqlx::query_scalar(
        "SELECT cursor_token FROM regcloud_source_cursor WHERE source_code='feed'",
    )
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(token, "advanced");
    tx.rollback().await?;
    deny(
        pool,
        owner,
        APP,
        insert(true, 0, ORG, &TaxId::generate(), &ids[0]),
        "23505",
        "regcloud_source_cursor_org_source_uq",
    )
    .await?;
    for (event, lock) in BAD_PROPOSALS {
        let mut tx = role_tx(pool, owner, APP, true).await?;
        let sql = proposal(ORG, &TaxId::generate(), event, lock);
        assert_eq!(
            sqlx::query(AssertSqlSafe(sql))
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        let err = tx.commit().await.err().ok_or("deferred parent accepted")?;
        assert!(
            matches!(&err,PgStoreError::Backend(s) if s.starts_with("database error (sqlstate=Some(\"23503\"),")),
            "{err}"
        );
    }
    Ok(())
}
