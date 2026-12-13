//! One process-local enrollment for interactive submission tests.
use super::{TestResult, journal_host::envelope};
use aifina_client_bridge::api::{CommandEnvelopeDto, HumanActorProofDto};
use aifina_core::{OrgId, canonicalize_jcs_bytes};
use aifina_testkit::document_scenario::Call;
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
pub(super) fn isolated(test: &str) -> TestResult<bool> {
    // Give this process its own enrollment file without changing global environment
    // variables in the multithreaded Rust test harness.
    if std::env::var_os("TKS_TEST_ENROLLMENT").is_none() {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("enrollment.json");
        let status = std::process::Command::new(std::env::current_exe()?)
            .env("TKS_TEST_ENROLLMENT", &path)
            .env("AIFINA_UKEP_HUMAN_KEYS", &path)
            .env("AIFINA_TKS_HUMAN_KEYS", &path)
            .env("AIFINA_BANK_HUMAN_KEYS", &path)
            .env("AIFINA_BANK_PREFLIGHT_DIR", dir.path())
            .arg("--exact")
            .arg(test)
            .status()?;
        assert!(status.success());
        return Ok(true);
    }
    Ok(false)
}
pub(super) fn approved(org: &OrgId, body: Value) -> TestResult<CommandEnvelopeDto> {
    approved_call(
        org,
        Call::new("ru.tks.submit", "approved", body),
        "tax.declaration.sign_submit",
    )
}
pub(super) fn approved_call(
    org: &OrgId,
    call: Call,
    ability: &str,
) -> TestResult<CommandEnvelopeDto> {
    let suffix = org.as_str().strip_prefix("org_").ok_or("org")?;
    let actor = format!("usr_{suffix}");
    let session = format!("ses_{suffix}");
    let rng = SystemRandom::new();
    let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
    let der = EcdsaKeyPair::generate_pkcs8(alg, &rng).map_err(|_| "key")?;
    let pair = EcdsaKeyPair::from_pkcs8(alg, der.as_ref(), &rng).map_err(|_| "signer")?;
    std::fs::write(
        std::env::var("TKS_TEST_ENROLLMENT")?,
        canonicalize_jcs_bytes(&json!([{
            "orgId":org,"actorId":actor,"keyId":"fixture","publicKeyB64":STANDARD.encode(pair.public_key().as_ref())
        }]))?,
    )?;
    let body = &call.body;
    let mut env = envelope(org, call.to_owned())?;
    let challenge = "chg_01J00000000000000000000001";
    let msg = canonicalize_jcs_bytes(&json!({"ability":ability,"orgId":org,"actorId":actor,
        "sessionId":session,"commandId":env.cmd_id,"idempotencyKey":env.idempotency_key,
        "challengeId":challenge,"payload":body}))?;
    env.actor_proof = Some(HumanActorProofDto {
        challenge_id: challenge.into(),
        key_id: "fixture".into(),
        algorithm: "ES256_HARDWARE".into(),
        digest_hex: hex::encode(Sha256::digest(&msg)),
        signature_b64: STANDARD.encode(pair.sign(&rng, &msg).map_err(|_| "signature")?.as_ref()),
        attestation_level: "test".into(),
    });
    Ok(env)
}
