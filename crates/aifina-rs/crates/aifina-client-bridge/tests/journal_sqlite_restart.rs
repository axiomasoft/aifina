//! The same posting contract through the native encrypted host before and after restart.
#[path = "journal_sqlite_restart/direct.rs"]
mod direct;
#[path = "journal_sqlite_restart/history.rs"]
mod history;
#[path = "journal_sqlite_restart/scope.rs"]
mod scope;
use aifina_client_bridge::api::*;
use aifina_core::{CommandReceiptId, OrgId, canonicalize_jcs_string};
use aifina_testkit::{
    document_scenario::Call,
    journal_scenario::exercise,
    license::{signed_license, write_test_axlic_keys},
};
use serde_json::Value;
fn envelope(org: &OrgId, c: Call) -> Result<CommandEnvelopeDto, String> {
    Ok(CommandEnvelopeDto {
        cmd_id: CommandReceiptId::generate().to_string(),
        idempotency_key: c.idempotency,
        org_id: org.to_string(),
        command_type: c.key.to_owned(),
        payload_jcs: canonicalize_jcs_string(&c.body).map_err(|e| e.to_string())?,
        expected_version: None,
        actor_proof: None,
    })
}
macro_rules! callbacks {
    (dispatch,$core:expr,$org:expr) => {
        async |c: Call| {
            let r = dispatch_command(&$core, envelope(&$org, c)?)
                .await
                .map_err(|e| e.to_string())?;
            Ok((r.aggregate_id, r.idempotency_replayed))
        }
    };
    (query,$core:expr) => {
        async |key: &str, v: Value| {
            let raw = query_metadata(
                &$core,
                key.to_owned(),
                canonicalize_jcs_string(&v).map_err(|e| e.to_string())?,
            )
            .await
            .map_err(|e| e.to_string())?;
            serde_json::from_str(&raw).map_err(|e| e.to_string())
        }
    };
}
#[tokio::test]
async fn journal_survives_encrypted_native_restart() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dir = root.path().join("store");
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let sk = write_test_axlic_keys(&dir)?;
    let dir = dir.to_string_lossy().into_owned();
    let seal = root.path().join("seal").to_string_lossy().into_owned();
    let org = OrgId::generate();
    let password = "StoreTesting#2026!";
    let init = initialize_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_test".into(),
        password.into(),
        seal.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut activation = envelope(
        &org,
        Call::new("lic.envelope.override", "license", Value::Null),
    )?;
    activation.payload_jcs = signed_license(&sk)?;
    activation.actor_proof = Some(HumanActorProofDto {
        challenge_id: "metadata-test".into(),
        key_id: "key".into(),
        algorithm: "Ed25519".into(),
        digest_hex: "0".repeat(64),
        signature_b64: "c2ln".into(),
        attestation_level: "HardwareBacked".into(),
    });
    dispatch_command(&init.core, activation)
        .await
        .map_err(|e| e.to_string())?;
    let scenario = exercise(
        callbacks!(dispatch, init.core, org),
        callbacks!(query, init.core),
    )
    .await?;
    assert!(
        dispatch_command(
            &init.core,
            envelope(&OrgId::generate(), scenario.reversal.clone())?
        )
        .await
        .is_err()
    );
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);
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
