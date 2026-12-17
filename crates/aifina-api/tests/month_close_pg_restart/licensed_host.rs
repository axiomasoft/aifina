//! Production entitlement activation for PostgreSQL restart and replay tests.
use super::{
    DB, database, guards_and_upgrade::configure_pg_org_and_period, initialize, licensed_bus, open,
    payroll_handler, placement,
};
use aifina_core::TenantCtx;
use aifina_store_pg::{PgPool, PgSemanticQuery};
use aifina_testkit::{
    TestPg19, month_close_fixtures::seed_weekday_production_calendar_sql,
    month_close_scenario::seed_month_close_tax_pack_sql,
};
use std::sync::Arc;

pub(super) async fn open_with_payroll(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
    journal: Arc<aifina_testkit::payroll_egress::ReceiptJournal>,
) -> Result<(PgPool, crate::pg_session::SessionBus, PgSemanticQuery), String> {
    let (pool, bus, reads) = open(pg, contexts).await?;
    // HR hires require the same external custody across host restarts.
    static KEYS: std::sync::LazyLock<Arc<aifina_org::pii_vault::InMemoryExternalRetentionKeyring>> =
        std::sync::LazyLock::new(Arc::default);
    let bus = licensed_bus(bus, placement(&pool, contexts))?.with_migration_keyring(KEYS.clone());
    Ok((
        pool.clone(),
        crate::pg_session::SessionBus::new(
            bus.with_payroll_handler(payroll_handler(journal)),
            placement(&pool, contexts),
        )?,
        reads,
    ))
}

pub(super) async fn ensure_schema_and_orgs(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
    lic_epoch: i64,
    period_epoch: i64,
) -> Result<PgPool, String> {
    static SCHEMA_READY: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    SCHEMA_READY
        .get_or_try_init(|| async {
            let boot = initialize(pg, &[]).await?;
            sqlx::raw_sql(sqlx::AssertSqlSafe(seed_month_close_tax_pack_sql()))
                .execute(&boot)
                .await
                .map_err(|e| e.to_string())?;
            // `seed_pg_org_and_accounts` places every org in the `ZZ` jurisdiction.
            let calendar = seed_weekday_production_calendar_sql("ZZ", 2026)?;
            sqlx::raw_sql(sqlx::AssertSqlSafe(calendar))
                .execute(&boot)
                .await
                .map_err(|e| e.to_string())?;
            boot.close().await;
            Ok::<(), String>(())
        })
        .await?;
    static SEED_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = SEED_LOCK.lock().await;
    for c in contexts {
        database::seed_pg_org_and_accounts(
            &admin,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
        configure_pg_org_and_period(&admin, c, period_epoch).await?;
    }
    let (pool, bus, _) = open_with_payroll(pg, contexts, Arc::default()).await?;
    for c in contexts {
        super::licensed_bus::activate_license(&bus, c, lic_epoch).await?;
    }
    pool.close().await;
    Ok(admin)
}
