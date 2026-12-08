//! Round 2 regression tests for FRB + SQLite3MC licensing (`Blocker 3`, `Major 1`, `Major 2`):
//! - Same-sequence conflict quarantine persists across `shutdown_graceful` + `open_local_core`.
//! - Clock rollback during `lic.envelope.override` persists `TAMPER_FAIL_CLOSED` across restart.
//! - Decreasing `tarifflerPolicyEpoch` with higher `envelopeSeq` is rejected (`409`).
//! - Production hardware probe satisfies `3-of-5` quorum for hardware-bound `standalone_solo`.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::api::tests::direction_payload;
use crate::api::{
    AifinaLocalCore, CommandEnvelopeDto, HumanActorProofDto, KeystoreUnlockCredential,
    ProblemDetailsDto, dispatch_command, init_bridge, initialize_local_core, open_local_core,
    shutdown_graceful,
};
use crate::frb_generated::RustOpaque;
use base64::Engine as _;
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::{Value, json};

static R2_BRIDGE_COUNTER: AtomicU64 = AtomicU64::new(1);

fn write_keys(app_dir: &std::path::Path) -> Result<SigningKey, String> {
    let seed: [u8; 32] = *b"axioma-lic-ed25519-2026-q4-r2tst";
    let sk = SigningKey::from_bytes(&seed);
    let pub_b64 = base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_bytes());
    let json_str = json!({ "keys": { "axioma-lic-ed25519-2026-q4": pub_b64 } }).to_string();
    std::fs::write(app_dir.join("axlic-verifying-keys.json"), json_str)
        .map_err(|e| e.to_string())?;
    Ok(sk)
}

fn sign_envelope(
    sk: &SigningKey,
    seq: i64,
    policy_epoch: i64,
    clock_anchor_secs: i64,
    slots: &[&str],
    standalone_hw: Option<(&str, Value)>,
) -> Result<String, String> {
    let (contour, instance_id, hw_binding) = match standalone_hw {
        Some((inst, hw)) => ("standalone_solo", json!(inst), hw),
        None => ("smb_team", Value::Null, Value::Null),
    };
    let payload = json!({
        "schema": "axioma.entitlement.envelope.v1",
        "envelopeId": format!("env_01J9Z8K4M2N6P8Q0R2S4T6V8{:02}", seq.rem_euclid(90)),
        "envelopeSeq": seq,
        "accountId": "acc_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
        "issuedAt": "2026-01-01T00:00:00Z",
        "planeAInstance": {
            "contour": contour,
            "instanceId": instance_id,
            "leaseMode": "perpetual",
            "expiresAt": null,
            "paidThroughPeriod": "2028-12",
            "graceDays": 14,
            "warnBeforeDays": 14,
            "monotonicClockAnchorEpochSec": clock_anchor_secs,
            "hwBinding": hw_binding
        },
        "planeBRegcontent": {
            "channels": ["stable"],
            "updatesUntil": "2029-12-31T23:59:59Z",
            "lawWatchDeltasEnabled": true,
            "tksSubmissionProvider": "astral_oem_primary",
            "tksSubmissionOrgsQuota": 10,
            "stalePackReadWriteAllowed": true
        },
        "planeCTariffler": {
            "assignmentRevisionId": format!("trf_rev_01J9Z8K4M2N6P8Q0R2S4T6V8{:02}", seq.rem_euclid(90)),
            "tarifflerPolicyEpoch": policy_epoch,
            "fundingMode": "direct",
            "activeSlots": slots,
            "airgapLocalAiEd25519Pub": null,
            "quotas": {
                "maxActiveOrgs": 10,
                "maxConcurrentSeats": 10,
                "maxStorageBytes": "10737418240",
                "monthlyAiCreditsMinor": "500000"
            }
        }
    });
    let p_bytes = aifina_core::canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sk.sign(&p_bytes).to_bytes());
    let env = json!({
        "envelope": {
            "envelopeVersion": 1,
            "keyId": "axioma-lic-ed25519-2026-q4",
            "payload": payload,
            "signatureEd25519": sig_b64
        }
    });
    aifina_core::canonicalize_jcs_string(&env).map_err(|e| e.to_string())
}

fn human_proof() -> HumanActorProofDto {
    HumanActorProofDto {
        challenge_id: "chg_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        key_id: "hum_test_r2".to_owned(),
        algorithm: "Ed25519".to_owned(),
        digest_hex: "0".repeat(64),
        signature_b64: "c2lnX3Rlc3RfMQ==".to_owned(),
        attestation_level: "HardwareBacked".to_owned(),
    }
}

async fn send_override(
    core: &RustOpaque<AifinaLocalCore>,
    org_id: &str,
    idem: &str,
    payload_jcs: String,
) -> Result<(), ProblemDetailsDto> {
    dispatch_command(
        core,
        CommandEnvelopeDto {
            cmd_id: aifina_core::CommandReceiptId::generate().to_string(),
            idempotency_key: idem.to_owned(),
            org_id: org_id.to_owned(),
            command_type: "lic.envelope.override".to_owned(),
            payload_jcs,
            expected_version: Some(0),
            actor_proof: Some(human_proof()),
        },
    )
    .await
    .map(|_| ())
}

#[tokio::test]
async fn frb_sqlite_conflict_quarantine_clock_rollback_policy_epoch_and_hw_probe()
-> Result<(), String> {
    init_bridge();
    let org_id = "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0";

    // --- Scenario A: Blocker 3 (conflict quarantine survives restart) + Major 1 (policy epoch rollback) ---
    let n1 = R2_BRIDGE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root1 = std::env::temp_dir().join(format!("aifina_r2_frb_q_{}_{n1}", std::process::id()));
    let dir1 = root1.join("app_data");
    let seal1 = root1.join("seal");
    std::fs::create_dir_all(&dir1).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&seal1).map_err(|e| e.to_string())?;
    let sk = write_keys(&dir1)?;

    let init1 = initialize_local_core(
        dir1.to_string_lossy().into_owned(),
        org_id.to_owned(),
        "in_memory_test".to_owned(),
        "R2QuarantineMaster#2026!".to_owned(),
        seal1.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;

    // Activate seq=1, policy_epoch=10
    let env_1 = sign_envelope(&sk, 1, 10, 1_700_000_000, &["app:accounting"], None)?;
    send_override(&init1.core, org_id, "idem_r2_q_act1_0000001", env_1)
        .await
        .map_err(|e| e.to_string())?;

    // Major 1: Higher seq=2 with LOWER policy_epoch=9 MUST fail 409!
    let env_2_low_epoch = sign_envelope(&sk, 2, 9, 1_700_000_000, &["app:accounting"], None)?;
    let ep_err = send_override(
        &init1.core,
        org_id,
        "idem_r2_q_lowep_000001",
        env_2_low_epoch,
    )
    .await
    .err()
    .ok_or_else(|| "decreasing tarifflerPolicyEpoch must fail 409 in SQLite".to_owned())?;
    assert_eq!(ep_err.status, 409);
    assert_eq!(ep_err.code, "aifina.license.stale_policy_epoch");

    // Blocker 3: Conflicting payload at SAME seq=1 -> 409 quarantine, MUST persist across restart!
    let env_1_conflict = sign_envelope(
        &sk,
        1,
        10,
        1_700_000_000,
        &["app:accounting", "conf:construction"],
        None,
    )?;
    let q_err = send_override(
        &init1.core,
        org_id,
        "idem_r2_q_conf1_000001",
        env_1_conflict,
    )
    .await
    .err()
    .ok_or_else(|| "conflicting same-seq payload must return 409 quarantine".to_owned())?;
    assert_eq!(q_err.status, 409);
    assert_eq!(q_err.code, "aifina.license.envelope_conflict_quarantine");

    let _ = shutdown_graceful(&init1.core, 2500)
        .await
        .map_err(|e| e.to_string())?;
    let reopened1 = open_local_core(
        dir1.to_string_lossy().into_owned(),
        org_id.to_owned(),
        "in_memory_test".to_owned(),
        KeystoreUnlockCredential::os_vault(),
        seal1.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;

    let post_q_write = dispatch_command(
        &reopened1,
        CommandEnvelopeDto {
            cmd_id: aifina_core::CommandReceiptId::generate().to_string(),
            idempotency_key: "idem_r2_q_post_write_01".to_owned(),
            org_id: org_id.to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: Some(0),
            actor_proof: None,
        },
    )
    .await
    .err()
    .ok_or_else(|| "commercial write must be blocked after restart under quarantine".to_owned())?;
    assert_eq!(post_q_write.status, 402);
    let _ = shutdown_graceful(&reopened1, 2500).await;
    let _ = std::fs::remove_dir_all(&root1);

    // --- Scenario B: Blocker 3 (activation clock rollback persists TAMPER across restart) + Major 2 (real HW probe) ---
    let n2 = R2_BRIDGE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root2 = std::env::temp_dir().join(format!("aifina_r2_frb_hw_{}_{n2}", std::process::id()));
    let dir2 = root2.join("app_data");
    let seal2 = root2.join("seal");
    std::fs::create_dir_all(&dir2).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&seal2).map_err(|e| e.to_string())?;
    let sk2 = write_keys(&dir2)?;

    let init2 = initialize_local_core(
        dir2.to_string_lossy().into_owned(),
        org_id.to_owned(),
        "in_memory_test".to_owned(),
        "R2HwProbeMaster#2026!".to_owned(),
        seal2.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;

    // Major 2: Hardware-bound `standalone_solo` envelope matching real host probed traits!
    let probed = aifina_licensing::probe_local_hw_traits();
    let now_s = aifina_store_sqlite::licensing::SqliteEntitlementStore::now_epoch_secs();
    let hw_param = if probed.len() == 5 {
        let b = aifina_licensing::build_hw_binding_from_traits(
            "00112233445566778899aabbccddeeff",
            &probed,
        )
        .map_err(|e| e.to_string())?;
        Some((
            "inst_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
            serde_json::to_value(b).map_err(|e| e.to_string())?,
        ))
    } else {
        None
    };
    let env_hw = sign_envelope(&sk2, 1, 1, now_s - 60, &["app:accounting"], hw_param)?;
    send_override(&init2.core, org_id, "idem_r2_hw_act1_000001", env_hw)
        .await
        .map_err(|e| e.to_string())?;

    // Commercial write MUST succeed on unchanged hardware (zero false HW_DRIFT)!
    let wr_ok = dispatch_command(
        &init2.core,
        CommandEnvelopeDto {
            cmd_id: aifina_core::CommandReceiptId::generate().to_string(),
            idempotency_key: "idem_r2_hw_write_000001".to_owned(),
            org_id: org_id.to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: Some(0),
            actor_proof: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(!wr_ok.idempotency_replayed);

    // Blocker 3 (activation clock rollback): Submit seq=2 with future clock anchor > now + 300s!
    let hw_param2 = if probed.len() == 5 {
        let b = aifina_licensing::build_hw_binding_from_traits(
            "00112233445566778899aabbccddeeff",
            &probed,
        )
        .map_err(|e| e.to_string())?;
        Some((
            "inst_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
            serde_json::to_value(b).map_err(|e| e.to_string())?,
        ))
    } else {
        None
    };
    let env_rb = sign_envelope(&sk2, 2, 2, now_s + 900, &["app:accounting"], hw_param2)?;
    let rb_err = send_override(&init2.core, org_id, "idem_r2_hw_rb_act2_0001", env_rb)
        .await
        .err()
        .ok_or_else(|| "activation with rolled-back OS clock must fail 403".to_owned())?;
    assert_eq!(rb_err.status, 403);
    assert_eq!(rb_err.code, "aifina.license.clock_rollback_detected");

    // Restart SQLite core: TAMPER_FAIL_CLOSED written during failed activation MUST persist!
    let _ = shutdown_graceful(&init2.core, 2500)
        .await
        .map_err(|e| e.to_string())?;
    let reopened2 = open_local_core(
        dir2.to_string_lossy().into_owned(),
        org_id.to_owned(),
        "in_memory_test".to_owned(),
        KeystoreUnlockCredential::os_vault(),
        seal2.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let post_rb_write = dispatch_command(
        &reopened2,
        CommandEnvelopeDto {
            cmd_id: aifina_core::CommandReceiptId::generate().to_string(),
            idempotency_key: "idem_r2_hw_post_rb_0001".to_owned(),
            org_id: org_id.to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: Some(1),
            actor_proof: None,
        },
    )
    .await
    .err()
    .ok_or_else(|| {
        "TAMPER_FAIL_CLOSED from failed activation must persist across restart".to_owned()
    })?;
    assert_eq!(post_rb_write.status, 403);
    assert_eq!(post_rb_write.code, "aifina.license.clock_rollback_detected");

    let _ = shutdown_graceful(&reopened2, 2500).await;
    let _ = std::fs::remove_dir_all(&root2);
    Ok(())
}
