//! Shared encrypted journal fixture for restart tests.
use aifina_client_bridge::api::*;
use aifina_core::{CommandReceiptId, OrgId, canonicalize_jcs_string};
use aifina_testkit::{
    document_scenario::Call,
    license::{signed_license, write_test_axlic_keys},
};
use serde_json::Value;
pub(super) fn envelope(org: &OrgId, c: Call) -> Result<CommandEnvelopeDto, String> {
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
        async |key: &str, v: serde_json::Value| {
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
type LocalHost = Result<
    (
        tempfile::TempDir,
        String,
        String,
        OrgId,
        InitializedLocalCore,
    ),
    String,
>;
pub(super) async fn initialize() -> LocalHost {
    initialize_for(OrgId::generate()).await
}
pub(super) async fn initialize_for(org: OrgId) -> LocalHost {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dir = root.path().join("store");
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let sk = write_test_axlic_keys(&dir)?;
    let dir = dir.to_string_lossy().into_owned();
    let seal = root.path().join("seal").to_string_lossy().into_owned();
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
    let activation = license_envelope(&org, "license", signed_license(&sk)?)?;
    dispatch_command(&init.core, activation)
        .await
        .map_err(|e| e.to_string())?;
    Ok((root, dir, seal, org, init))
}

pub(super) fn license_envelope(
    org: &OrgId,
    key: &str,
    raw: String,
) -> Result<CommandEnvelopeDto, String> {
    let mut activation = envelope(org, Call::new("lic.envelope.override", key, Value::Null))?;
    activation.payload_jcs = raw;
    activation.actor_proof = Some(HumanActorProofDto {
        challenge_id: "metadata-test".into(),
        key_id: "key".into(),
        algorithm: "Ed25519".into(),
        digest_hex: "0".repeat(64),
        signature_b64: "c2ln".into(),
        attestation_level: "HardwareBacked".into(),
    });
    Ok(activation)
}
