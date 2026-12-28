//! Exercise the encrypted local core, reopening the same vault without provisioning.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_store_sqlite::adapters::finbridge::fixtures::{
    Database, Result,
    matrix::{self, Exercise},
};
use aifina_testkit::finbridge::SettlementSetup;

#[expect(
    unused_macros,
    reason = "The signed service uses the application ports directly"
)]
#[path = "support/journal_host.rs"]
mod journal_host;

async fn run(case: Exercise) -> Result {
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    {
        let (db, bus, query, ctx) = init.core.settlement_ports();
        let ctx = ctx?;
        db.execute(&format!("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{}',1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}')", ctx.tenant_id)).await?;
        matrix::annual(&SettlementSetup, db, bus, &query, ctx, case, false).await?;
    }
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let core = open_local_core(
        dir,
        org.to_string(),
        "in_memory_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    let (db, bus, query, ctx) = core.settlement_ports();
    matrix::annual(&SettlementSetup, db, bus, &query, ctx?, case, true).await?;
    db.expect("PRAGMA foreign_key_check", &[]).await?;
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}

#[tokio::test]
async fn annual_revenue() -> Result {
    run(Exercise::Revenue).await
}
#[tokio::test]
async fn pending_prefix() -> Result {
    run(Exercise::Recovery).await
}
#[tokio::test]
async fn checkpoint_close() -> Result {
    run(Exercise::Close).await
}
