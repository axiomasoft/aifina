//! Encrypted native restart, hardware-proof wire contract and durable item inventory.
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_bytes};
use aifina_testkit::{
    document_scenario::Call,
    tks_history::{ORG, TENANT},
    tks_receipts::{ID, filing, signature},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
#[path = "../../aifina-testkit/tests/support/tks_demands.rs"]
mod demands;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[expect(
    unused_macros,
    dead_code,
    reason = "Use native initialization and envelopes in a dedicated restart binary"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use demands::*;
use encrypted_connection::with_encrypted_conn;
use journal_host::*;
const PASSWORD: &str = "StoreTesting#2026!";
const ACTOR: &str = "usr_01J00000000000000000000001";

#[tokio::test]
async fn poll_resume_and_answer() -> TestResult {
    // Give this process its own enrollment file without changing global environment
    // variables in the multithreaded Rust test harness.
    if std::env::var_os("TKS_TEST_ENROLLMENT").is_none() {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("enrollment.json");
        let status = std::process::Command::new(std::env::current_exe()?)
            .env("TKS_TEST_ENROLLMENT", &path)
            .env("AIFINA_TKS_HUMAN_KEYS", &path)
            .arg("--exact")
            .arg("poll_resume_and_answer")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let (_root, dir, seal, org, init) = initialize_for(OrgId::parse(ORG)?).await?;
    let close = async |core| -> TestResult {
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        Ok(())
    };
    close(init.core).await?;
    let path = Path::new(&dir);
    let (global, rows) = filing(false)?;
    with_encrypted_conn(path, |db| {
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
            VALUES (?1,1000,'Test','ZZ','USD','LEGAL_ENTITY',?2,1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[ORG,TENANT]).map_err(|e|e.to_string())?;
        db.execute_batch(&format!("{global}\n{rows}"))
            .map_err(|e| e.to_string())
    })?;
    let open = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };
    let core = open().await?;
    let forged = envelope(
        &org,
        Call::new(RECORD, "forged", json!({"digest":"caller"})),
    )?;
    let e = dispatch_command(&core, forged)
        .await
        .err()
        .ok_or("direct intake")?;
    assert_eq!((e.status, e.code.as_str()), (403, FORBIDDEN));
    let cycle = async |core: &_, reopened| {
        exercise(
            reopened,
            async || {
                Ok(serde_json::from_str(
                    &query_metadata(core, VIEW.into(), "{}".into()).await?,
                )?)
            },
            async |ops, g| core.poll_tks(ops, g).await.map_err(|e| (e.status, e.code)),
        )
        .await
    };
    let first = cycle(&core, false).await?;
    close(core).await?;
    let core = open().await?;
    let ids = cycle(&core, true).await?;
    assert_eq!(ids, first);
    let [desk, counter, archive] = &ids;
    for id in [archive, counter] {
        let env = envelope(&org, Call::new(PACKAGE, id, package(id, false)))?;
        let e = dispatch_command(&core, env)
            .await
            .err()
            .ok_or("wrong article")?;
        assert_eq!((e.status, e.code.as_str()), (422, INVALID));
    }
    for (tag, understated) in [("first", false), ("repeat", false), ("amend", true)] {
        let env = envelope(&org, Call::new(PACKAGE, tag, package(desk, understated)))?;
        assert_eq!(dispatch_command(&core, env).await?.aggregate_id, *desk);
    }
    close(core).await?;
    with_encrypted_conn(path, |db| {
        let run = || -> TestResult {
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM ru_tks_demand_item_submission WHERE org_id=?1",
                    [ORG],
                    |r| r.get::<_, i64>(0)
                )?,
                0
            );
            for (tag, understated) in [("first", false), ("repeat", false), ("amend", true)] {
                let raw:String=db.query_row("SELECT result_jcs FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
                    (ORG,format!("metadata-contract-{tag}")),|r|r.get(0))?;
                verify_package(&serde_json::from_str(&raw)?, desk, understated)?;
            }
            Ok(())
        };
        run().map_err(|e| e.to_string())
    })?;
    let core = open().await?;
    let request = approved(&org, inventory(desk))?;
    assert!(
        !dispatch_command(&core, request.clone())
            .await?
            .idempotency_replayed
    );
    close(core).await?;
    let core = open().await?;
    assert!(dispatch_command(&core, request).await?.idempotency_replayed);
    close(core).await?;
    with_encrypted_conn(path, |db| {
        let links = db
            .prepare(LINKS)
            .and_then(|mut s| {
                s.query_map([ORG], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|e| e.to_string())?;
        assert_eq!(links, EXPECT);
        Ok(())
    })?;
    Ok(())
}

fn approved(org: &OrgId, response: Value) -> TestResult<CommandEnvelopeDto> {
    let rng = SystemRandom::new();
    let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
    let der = EcdsaKeyPair::generate_pkcs8(alg, &rng).map_err(|_| "key")?;
    let pair = EcdsaKeyPair::from_pkcs8(alg, der.as_ref(), &rng).map_err(|_| "signer")?;
    std::fs::write(
        std::env::var("TKS_TEST_ENROLLMENT")?,
        canonicalize_jcs_bytes(&json!([{
            "orgId":ORG,"actorId":ACTOR,"keyId":"fixture","publicKeyB64":STANDARD.encode(pair.public_key().as_ref())
        }]))?,
    )?;
    let body = json!({"authorityCode":"7701","returnId":"tax_01J0000000000000000000041M","submissionId":ID,
        "signatureB64":signature(),"response":response,"approvalIssuedAt":jiff::Timestamp::now().as_second()});
    let mut env = envelope(org, Call::new("ru.tks.submit", "approved", body.to_owned()))?;
    let challenge = "chg_01J00000000000000000000001";
    let msg = canonicalize_jcs_bytes(
        &json!({"ability":"tax.declaration.sign_submit","orgId":ORG,"actorId":ACTOR,
        "sessionId":"ses_01J00000000000000000000001","commandId":env.cmd_id,"idempotencyKey":env.idempotency_key,
        "challengeId":challenge,"payload":body}),
    )?;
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
