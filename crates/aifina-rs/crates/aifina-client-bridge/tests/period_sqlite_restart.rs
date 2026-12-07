//! Close via native dispatch and read the fenced epoch after reopening the encrypted file.
use aifina_client_bridge::api::*;
use aifina_core::canonicalize_jcs_string;
use aifina_testkit::period_scenario;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[tokio::test]
async fn book_epoch_survives_native_restart() -> Result<(), String> {
    let (_root, dir, seal, org, init) = initialize().await?;
    let core = init.core;
    let first = dispatch_command(&core, envelope(&org, period_scenario::close())?)
        .await
        .map_err(|e| e.to_string())?;
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    let reopened = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;
    period_scenario::verify(
        &first.cmd_receipt_id,
        async |call| {
            let r = dispatch_command(&reopened, envelope(&org, call)?)
                .await
                .map_err(|e| e.to_string())?;
            Ok((r.cmd_receipt_id, r.idempotency_replayed))
        },
        callbacks!(query, reopened),
    )
    .await?;
    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}
