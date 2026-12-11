//! SQLite 3.54+ STRICT settlement restart E2E, P3.3 upgrade path, and trigger/authorizer parity.

#[path = "settlement_sqlite_restart/direct_and_upgrade.rs"]
mod direct_and_upgrade;
#[path = "settlement_sqlite_restart/fx.rs"]
mod fx;
#[path = "settlement_sqlite_restart/fx_atomicity.rs"]
mod fx_atomicity;

use aifina_client_bridge::api::*;
use aifina_core::{CommandReceiptId, OrgId, canonicalize_jcs_string};
use aifina_testkit::{
    document_scenario::Call,
    license::{signed_license, write_test_axlic_keys},
    settlement_scenario::exercise_before_restart,
};
use serde_json::Value;

pub(crate) fn envelope(org: &OrgId, c: Call) -> Result<CommandEnvelopeDto, String> {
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

/// `<view>#page` returns the rows with the keyset cursor; the plain key still returns bare rows.
async fn verify_page_envelope(
    read: impl AsyncFn(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let ids = |rows: &Value| -> Result<Vec<String>, String> {
        rows.as_array()
            .ok_or("rows must be an array")?
            .iter()
            .map(|r| Ok(r["id"].as_str().ok_or("id")?.to_owned()))
            .collect()
    };
    let all = ids(&read("fin.open_items", serde_json::json!({})).await?)?;
    if all.len() < 3 {
        return Err("scenario must leave more than two open items".to_owned());
    }
    let mut walked = Vec::new();
    let mut filters = serde_json::json!({"pageSize": 2});
    for _ in 0..=all.len() {
        let page = read("fin.open_items#page", filters.clone()).await?;
        walked.extend(ids(&page["data"])?);
        match page["nextCursor"].as_str() {
            Some(cursor) => filters["cursor"] = cursor.into(),
            None => break,
        }
    }
    if walked != all {
        return Err(format!("cursor walk {walked:?} differs from {all:?}"));
    }
    Ok(())
}

#[tokio::test]
async fn settlement_survives_encrypted_native_restart_and_enforces_sqlite_guards()
-> Result<(), String> {
    // 1. Upgrade path of filled P3.3 & P3.4 SQLite DBs calling production `apply_settlement_migration`
    //    verbatim, plus direct SQLite trigger / authorizer / FK / WORM / view parity checks.
    direct_and_upgrade::verify_p33_upgrade_and_direct_guards()?;
    fx::verify_p34_fx_upgrade_sqlite()?;

    // 2. Clean encrypted native host with mid-tranche shutdown + reopen.
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dir = root.path().join("store");
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let sk = write_test_axlic_keys(&dir)?;
    let dir_s = dir.to_string_lossy().into_owned();
    let seal = root.path().join("seal").to_string_lossy().into_owned();
    let org = OrgId::generate();
    let password = "StoreTesting#2026!";

    let init = initialize_local_core(
        dir_s.clone(),
        org.to_string(),
        "in_memory_test".into(),
        password.into(),
        seal.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;
    // Local stores get `core_organization` from onboarding or a 1C import, and the RUB advance
    // tail of `settlement.payment.post` binds the org to the verified tenant (P9.3a), so seed the
    // row the way onboarding would before the first command.
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);
    fx::open_standalone(&dir, password)?
        .execute(
            "INSERT INTO core_organization (id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings) \
             VALUES (?1,1000,'Local Org','RU','RUB','LEGAL_ENTITY',NULL,1,'ACTIVE','{}')",
            [org.as_str()],
        )
        .map_err(|e| e.to_string())?;
    let core = open_local_core(
        dir_s.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(password.into(), false),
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
        challenge_id: "settlement-test".into(),
        key_id: "key".into(),
        algorithm: "Ed25519".into(),
        digest_hex: "0".repeat(64),
        signature_b64: "c2ln".into(),
        attestation_level: "HardwareBacked".into(),
    });
    dispatch_command(&core, activation)
        .await
        .map_err(|e| e.to_string())?;

    let scenario =
        exercise_before_restart(callbacks!(dispatch, core, org), callbacks!(query, core)).await?;

    // Foreign organization command rejected.
    if dispatch_command(
        &core,
        envelope(&OrgId::generate(), scenario.replay_call.clone())?,
    )
    .await
    .is_ok()
    {
        return Err("foreign organization settlement command must fail".to_owned());
    }

    // Mid-tranche shutdown, seed FX reference tables, & encrypted reopen!
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    fx::seed_sqlite_fx_reference(&dir, password, &org)?;

    let reopened = open_local_core(
        dir_s.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(password.into(), false),
        seal.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    scenario
        .exercise_after_restart(
            callbacks!(dispatch, reopened, org),
            callbacks!(query, reopened),
        )
        .await?;
    verify_page_envelope(callbacks!(query, reopened)).await?;
    let fx_state = aifina_testkit::settlement_scenario::fx::exercise_fx_before_restart(
        callbacks!(dispatch, reopened, org),
        callbacks!(query, reopened),
        &scenario.dir,
        &scenario.art,
    )
    .await?;

    // Mid-FX-cycle shutdown & encrypted reopen between month-end and partial settlements!
    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(reopened);

    let reopened_fx = open_local_core(
        dir_s,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(password.into(), false),
        seal.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    fx_state
        .exercise_fx_after_restart(
            callbacks!(dispatch, reopened_fx, org),
            callbacks!(query, reopened_fx),
        )
        .await?;

    shutdown_graceful(&reopened_fx, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(reopened_fx);

    direct_and_upgrade::verify_sqlite_rollback_receipt_and_outbox(&dir, org.as_str(), password)?;
    fx::verify_sqlite_fx_guards(&dir, org.as_str(), password, &fx_state)?;
    fx_atomicity::verify_sqlite_fx_atomicity_and_race(&dir, &org, password, &seal, &fx_state)
        .await?;
    Ok(())
}
