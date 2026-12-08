//! USN onboarding and book recognition on the encrypted native command/query paths.
use aifina_client_bridge::api::*;
use aifina_core::canonicalize_jcs_string;
use aifina_testkit::{document_scenario::Call, usn_scenario, vat_scenario::fixtures};
use serde_json::json;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
use journal_host::*;
const PASSWORD: &str = "StoreTesting#2026!";
#[tokio::test]
async fn posted_cash_and_lot_sources_feed_the_scoped_book() -> Result<(), String> {
    let (root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);
    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let (seed, sources) = usn_scenario::seed(&org)?;
    encrypted_connection::with_encrypted_conn(&root.path().join("store"), |conn| {
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,'USN','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()]).map_err(|e|e.to_string())?;
        tx.execute_batch(&fixtures::seed_ru_vat_sql(&org, &rel, false)?)
            .map_err(|e| e.to_string())?;
        tx.execute_batch(&seed).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    })?;
    let core = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;
    let write = callbacks!(dispatch, core, org);
    write(Call::new("coa.profile.bootstrap","usn-coa",json!({"profileJcs":include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),"currency":"RUB","effectiveOn":"2024-01-01"}))).await?;
    write(Call::new("tax.install_pack", "usn-install", rel.request)).await?;
    usn_scenario::exercise(write, callbacks!(query, core), &sources).await
}
