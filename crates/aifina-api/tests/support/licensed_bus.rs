//! Test entitlement activation through the production PostgreSQL command bus.
use crate::journal_host::command;
use aifina_core::TenantCtx;
use aifina_store_pg::PgCommandBus;
use aifina_testkit::document_scenario::Call;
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

pub(super) async fn activate_license(
    bus: &PgCommandBus,
    ctx: &TenantCtx,
    lic_epoch: i64,
) -> Result<(), String> {
    let license = aifina_testkit::license::signed_license_for_account(
        &aifina_testkit::license::test_signing_key(),
        ctx.tenant_id.as_str(),
        lic_epoch,
        "2029-12-31T23:59:59Z",
    )?;
    let body = serde_json::from_str(&license).map_err(|e| e.to_string())?;
    command(
        bus,
        ctx,
        Call::new("lic.envelope.override", "license-activation", body),
    )
    .await?;
    Ok(())
}
