//! The same posting contract through the native encrypted host before and after restart.
#[path = "journal_sqlite_restart/direct.rs"]
mod direct;
#[path = "journal_sqlite_restart/history.rs"]
mod history;
#[path = "journal_sqlite_restart/scope.rs"]
mod scope;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_testkit::{document_scenario::Call, journal_scenario::exercise};
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[tokio::test]
async fn journal_survives_encrypted_native_restart() -> Result<(), String> {
    let (_root, dir, seal, org, init) = initialize().await?;
    let core = init.core;
    let password = "StoreTesting#2026!";
    let scenario = exercise(callbacks!(dispatch, core, org), callbacks!(query, core)).await?;
    assert!(
        dispatch_command(
            &core,
            envelope(&OrgId::generate(), scenario.reversal.clone())?
        )
        .await
        .is_err()
    );
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    let reopened = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(password.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;
    scenario
        .verify_restart(
            callbacks!(dispatch, reopened, org),
            callbacks!(query, reopened),
        )
        .await?;
    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}
