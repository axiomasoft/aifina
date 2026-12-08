//! Production entitlement activation for PostgreSQL restart and replay tests.
use super::{
    DB, command, database, guards_and_upgrade::configure_pg_org_and_period, initialize,
    open_with_payroll,
};
use aifina_core::TenantCtx;
use aifina_store_pg::{PgCommandBus, PgPool};
use aifina_testkit::{
    TestPg19, document_scenario::Call, month_close_scenario::seed_month_close_tax_pack_sql,
};
use std::sync::Arc;

pub(super) fn licensed_bus(
    bus: PgCommandBus,
    router: Arc<aifina_store_pg::PlacementRouter>,
) -> Result<PgCommandBus, String> {
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert(
        "axioma-lic-ed25519-2026-q4",
        aifina_testkit::license::test_signing_key().verifying_key(),
    );
    let store = aifina_store_pg::PgEntitlementStore::try_new(
        router,
        None,
        aifina_store_pg::PgLicensingConfig {
            verifying_keys: keys,
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(bus.with_entitlement_store(Arc::new(store)))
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
        let license = aifina_testkit::license::signed_license_for_account(
            &aifina_testkit::license::test_signing_key(),
            c.tenant_id.as_str(),
            lic_epoch,
            "2029-12-31T23:59:59Z",
        )?;
        let body = serde_json::from_str(&license).map_err(|e| e.to_string())?;
        command(
            &bus,
            c,
            Call::new("lic.envelope.override", "close-license-activation", body),
        )
        .await?;
    }
    pool.close().await;
    Ok(admin)
}
