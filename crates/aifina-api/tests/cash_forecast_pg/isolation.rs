//! Exercise the live catalog and raw policies independently of application predicates.
use super::{Check, PgPool, TenantCtx, TestPg19, database, role_tx};
use aifina_core::OrgId;
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, adapters::tax,
};

// The PG root migration enforces this FK before the generated bank schema is installed.
pub(super) const CURRENCY: &str = "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING";

const INSERT:&str="INSERT INTO trs_cash_forecast_snap
    (org_id,id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,
    min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,daily_series_jcs,
    narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs)
    VALUES($1,'pay_01J00000000000000000000099','2026-06-05',$2,'RUB',17,0,17,17,17,'[]','control','[]','[]')";

fn state(e: sqlx::Error, expected: &str) {
    assert_eq!(
        e.as_database_error().and_then(|d| d.code()).as_deref(),
        Some(expected),
        "{e}"
    );
}

pub(super) async fn catalog(pool: &PgPool) -> Check {
    let policies:Vec<(String,String,bool)>=sqlx::query_as(
        "SELECT polname::text,polcmd::text,polpermissive FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid
        WHERE c.oid='public.trs_cash_forecast_snap'::regclass AND c.relrowsecurity AND c.relforcerowsecurity
        AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY polname")
        .fetch_all(pool).await?;
    assert_eq!(
        policies,
        [
            ("axg_scope_delete".into(), "d".into(), true),
            ("axg_scope_insert".into(), "a".into(), true),
            ("axg_scope_select".into(), "r".into(), true),
            ("axg_scope_update".into(), "w".into(), true),
            ("axg_tenant".into(), "*".into(), false)
        ]
    );
    let keys:Vec<String>=sqlx::query_scalar("SELECT pg_get_constraintdef(oid) FROM pg_constraint
        WHERE conrelid='public.trs_cash_forecast_snap'::regclass AND contype IN ('p','f') ORDER BY contype")
        .fetch_all(pool).await?;
    assert_eq!(
        keys,
        [
            "FOREIGN KEY (org_id) REFERENCES core_organization(id) ON DELETE RESTRICT",
            "PRIMARY KEY (org_id, id)"
        ]
    );
    Ok(())
}

pub(super) async fn check(
    admin: &PgPool,
    pool: &PgPool,
    owner: &TenantCtx,
    peers: &[&TenantCtx],
    n: i64,
) -> Check {
    catalog(pool).await?;
    for c in peers {
        let mut tx = role_tx(pool, c, "axioma_app", true).await?;
        sqlx::query(INSERT)
            .bind(c.org_id.as_str())
            .bind(30_i64)
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    for (c, count) in std::iter::once((owner, n)).chain(peers.iter().map(|&c| (c, 1))) {
        let mut tx = role_tx(pool, c, "axioma_app", false).await?;
        let visible: Vec<(String, i64)> =
            sqlx::query_as("SELECT org_id,count(*) FROM trs_cash_forecast_snap GROUP BY org_id")
                .fetch_all(tx.conn())
                .await?;
        assert_eq!(visible, [(c.org_id.to_string(), count)]);
        tx.commit().await?;
    }
    for c in peers {
        let mut tx = role_tx(pool, owner, "axioma_app", true).await?;
        state(
            sqlx::query(INSERT)
                .bind(c.org_id.as_str())
                .bind(90_i64)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("foreign insert")?,
            "42501",
        );
        tx.rollback().await?;
        // A mutable source has an UPDATE grant, so RLS must filter foreign rows to zero.
        let mut tx = role_tx(pool, c, "axioma_app", true).await?;
        assert_eq!(
            sqlx::query("UPDATE bnk_daily_balance SET closing_minor=0")
                .execute(tx.conn())
                .await?
                .rows_affected(),
            0
        );
        tx.rollback().await?;
    }
    for (pool, role, id, days, code) in [
        (pool, "axioma_app", &owner.org_id, 31, "23514"),
        (admin, "postgres", &OrgId::generate(), 30, "23503"),
    ] {
        let mut tx = role_tx(pool, owner, role, true).await?;
        state(
            sqlx::query(INSERT)
                .bind(id.as_str())
                .bind(i64::from(days))
                .execute(tx.conn())
                .await
                .err()
                .ok_or("bad snapshot")?,
            code,
        );
        tx.rollback().await?;
    }
    for sql in [
        "UPDATE trs_cash_forecast_snap SET free_cash_b0_minor=0",
        "DELETE FROM trs_cash_forecast_snap",
    ] {
        for (pool, role, code) in [(pool, "axioma_app", "42501"), (admin, "postgres", "55000")] {
            let mut tx = role_tx(pool, owner, role, true).await?;
            let e = sqlx::query(sql)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("changed WORM snapshot")?;
            if code == "55000" {
                assert!(e.to_string().contains("ERR_WORM_IMMUTABLE"));
            }
            state(e, code);
            tx.rollback().await?;
        }
    }
    Ok(())
}

pub(super) async fn predecessor(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Check {
    sqlx::query("CREATE DATABASE forecast_history")
        .execute(admin)
        .await?;
    let db = PgPool::connect(&pg.dsn("forecast_history", "postgres", "metadata_admin")).await?;
    let (parent, tail) = PG19_SDK_BASELINE_TABLES_RLS_SQL
        .split_once("-- Table: public.trs_cash_forecast_snap")
        .ok_or("forecast marker")?;
    let (_, after) = tail
        .split_once("-- Table: public.trs_budget_scope")
        .ok_or("budget marker")?;
    for ddl in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    ] {
        sqlx::raw_sql(ddl).execute(&db).await?;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("{parent}{after}")))
        .execute(&db)
        .await?;
    sqlx::query(CURRENCY).execute(&db).await?;
    let mut tx = role_tx(&db, c, "postgres", true).await?;
    sqlx::query("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES($1,$2,1,'History','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')")
        .bind(c.org_id.as_str()).bind(c.tenant_id.as_str()).execute(tx.conn()).await?;
    sqlx::query("INSERT INTO tax_obligation(org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id)
        VALUES($1,'tax_01J00000000000000000000011',1,'VAT','2026-05','2026-06-28',80000000,'ACCRUED','tax_01J00000000000000000000099')")
        .bind(c.org_id.as_str()).execute(tx.conn()).await?;
    tx.commit().await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('trs_cash_forecast_snap') IS NULL")
            .fetch_one(&db)
            .await?
    );
    database::apply_dp_ddl(&db).await?;
    // The historical parent predates placement. Bind it to the newly installed writer
    // epoch and lineage before exercising the migrated table as the application role.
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
    let db = PgPool::connect(&pg.dsn("forecast_history", "postgres", "metadata_admin")).await?;
    tax::migrate(&db).await?;
    catalog(&db).await?;
    let runtime =
        PgPool::connect(&pg.dsn("forecast_history", "aifina_runtime", "metadata_runtime")).await?;
    let mut tx = role_tx(&runtime, c, "axioma_app", true).await?;
    let amount: i64 = sqlx::query_scalar(
        "SELECT amount_minor FROM tax_obligation WHERE id='tax_01J00000000000000000000011'",
    )
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(amount, 80_000_000);
    assert_eq!(
        sqlx::query(INSERT)
            .bind(c.org_id.as_str())
            .bind(30_i64)
            .execute(tx.conn())
            .await?
            .rows_affected(),
        1
    );
    tx.commit().await?;
    check(&db, &runtime, c, &[], 1).await?;
    runtime.close().await;
    db.close().await;
    Ok(())
}
