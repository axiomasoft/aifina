use super::*;
use aifina_core::Money;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

static BRIDGE_TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

use aifina_testkit::license::{signed_license, write_test_axlic_keys};

mod authority;
mod licensing;

pub(crate) fn direction_payload(name: &str) -> Result<String, String> {
    let id = aifina_core::PrefixedUlid::generate("dir").map_err(|e| e.to_string())?;
    aifina_core::canonicalize_jcs_string(&serde_json::json!({"id":id,"name":name}))
        .map_err(|e| e.to_string())
}

async fn activate_test_axlic(
    core: &RustOpaque<AifinaLocalCore>,
    sk: &ed25519_dalek::SigningKey,
    org_id: &str,
) -> Result<(), String> {
    let env_jcs = signed_license(sk)?;
    let _ = dispatch_command(
        core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8AZ".to_owned(),
            idempotency_key: "idem_axlic_init_000000000000001".to_owned(),
            org_id: org_id.to_owned(),
            command_type: "lic.envelope.override".to_owned(),
            payload_jcs: env_jcs,
            expected_version: Some(0),
            actor_proof: Some(HumanActorProofDto {
                challenge_id: "chg_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                key_id: "hum_test_1".to_owned(),
                algorithm: "Ed25519".to_owned(),
                digest_hex: "0".repeat(64),
                signature_b64: "c2lnX3Rlc3RfMQ==".to_owned(),
                attestation_level: "HardwareBacked".to_owned(),
            }),
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[test]
fn money_dto_rejects_floats_and_roundtrips_canonical_i64() -> Result<(), String> {
    let valid = MoneyDto {
        minor: "-999999999999999".to_owned(),
        currency: "RUB".to_owned(),
    };
    let money = Money::try_from(valid.clone())?;
    assert_eq!(money.minor, -999_999_999_999_999);
    assert_eq!(MoneyDto::from(money), valid);

    for bad in [
        "",
        "+1",
        "12.50",
        "1e5",
        "0125",
        "-0",
        "99999999999999999999",
    ] {
        let err = Money::try_from(MoneyDto {
            minor: bad.to_owned(),
            currency: "RUB".to_owned(),
        });
        assert!(
            err.is_err(),
            "expected invalid money string '{bad}' to fail"
        );
    }
    Ok(())
}

#[tokio::test]
async fn local_core_bridge_lifecycle_dispatch_cas_suspend_and_shutdown() -> Result<(), String> {
    init_bridge();
    let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("aifina_p16_bridge_{}_{}", std::process::id(), n));
    let dir = root.join("app_data");
    let seal_dir = root.join("external_seal");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
    let lic_sk = write_test_axlic_keys(&dir)?;

    // Weak/empty password MUST be rejected (no compiled-in default password!).
    let weak_res = initialize_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        "short".to_owned(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await;
    assert_eq!(weak_res.err().map(|e| e.status), Some(400));

    // Open before initialize MUST fail with 404 (never silently initialize with hardcoded password).
    let uninit_open = open_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        KeystoreUnlockCredential::os_vault(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await;
    assert_eq!(uninit_open.err().map(|e| e.status), Some(404));

    // Initialize with unique user master password and verify 24-word BIP-39 mnemonic returned!
    let initialized = initialize_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        "UniqueUserMasterPass#2026!".to_owned(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        initialized
            .recovery_mnemonic_24_words
            .split_whitespace()
            .count(),
        24,
        "initialize_local_core MUST return the 24-word BIP-39 recovery mnemonic"
    );
    let core = initialized.core;
    assert_eq!(authority_write_mode(&core), "ACTIVE_WRITER");
    activate_test_axlic(&core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;

    // 1. UiSchemaV2 canonical fetch.
    let schema_jcs = fetch_ui_schema_v2(&core, "ledger.manual_memo".to_owned())
        .await
        .map_err(|e| e.to_string())?;
    assert!(schema_jcs.contains("\"schemaVersion\":\"aifina.ui/v2\""));

    // 2. Dispatch idempotent command via CommandBus & verify replay.
    let env = CommandEnvelopeDto {
        cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        idempotency_key: "idem_bridge_0000000000000001".to_owned(),
        org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        command_type: "org.direction.create".to_owned(),
        payload_jcs: direction_payload("Operations")?,
        expected_version: Some(0),
        actor_proof: None,
    };
    let r1 = dispatch_command(&core, env.clone())
        .await
        .map_err(|e| e.to_string())?;
    assert!(!r1.idempotency_replayed);
    assert_eq!(r1.new_version, 1);

    let r2 = dispatch_command(&core, env.clone())
        .await
        .map_err(|e| e.to_string())?;
    assert!(r2.idempotency_replayed);
    assert_eq!(r2.cmd_receipt_id, r1.cmd_receipt_id);
    assert_eq!(r2.committed_at_utc_ms, r1.committed_at_utc_ms);

    // 3. Reject float literal in command payload_jcs.
    let float_env = CommandEnvelopeDto {
        cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
        idempotency_key: "idem_bridge_0000000000000002".to_owned(),
        org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        command_type: "ledger.post_manual_memo".to_owned(),
        payload_jcs: r#"{"amount":125.50}"#.to_owned(),
        expected_version: Some(1),
        actor_proof: None,
    };
    let invalid = dispatch_command(&core, float_env)
        .await
        .err()
        .ok_or("accepted float")?;
    assert_eq!(
        (invalid.status, invalid.code.as_str()),
        (400, "aifina.core.invalid_payload")
    );

    // 4. Zero-copy Vec<u8> PDF/A & CAS attachment round-trip.
    let (meta, pdf_bytes) = render_document_pdf_a(
        &core,
        "upd_970".to_owned(),
        "doc_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "a-2u+ua-1".to_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(meta.mime_type, "application/pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-1.7"));

    let vault_uri = core
        .engine
        .put_attachment_bytes(&pdf_bytes, "application/pdf", "idem_att_0000000000000001")
        .await
        .map_err(|e| e.to_string())?;
    let loaded = load_attachment_bytes(&core, vault_uri, None)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(loaded, pdf_bytes);

    // 5. Mobile suspend -> resume -> Desktop shutdown_graceful (0 FDs, subsequent writes -> 503).
    let sus = suspend_storage(&core).await.map_err(|e| e.to_string())?;
    assert!(sus.drained_cleanly);
    assert_eq!(sus.open_sqlite_connections, 0);

    resume_storage(&core).await.map_err(|e| e.to_string())?;

    let sd = shutdown_graceful(&core, 2500)
        .await
        .map_err(|e| e.to_string())?;
    assert!(sd.drained_cleanly);
    assert_eq!(sd.open_sqlite_connections, 0);

    let after_sd = dispatch_command(
        &core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W2".to_owned(),
            idempotency_key: "idem_bridge_0000000000000003".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: None,
            actor_proof: None,
        },
    )
    .await;
    assert_eq!(after_sd.err().map(|e| e.status), Some(503));

    // 6. Reopen across restart with MasterPassword -> idempotency key MUST replay exact
    // original receipt with `idempotency_replayed: true` (and reject different payload with 409)!
    let reopened = open_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_empty_test".to_owned(),
        KeystoreUnlockCredential::master_password("UniqueUserMasterPass#2026!".to_owned(), false),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(authority_write_mode(&reopened), "ACTIVE_WRITER");

    // Re-submit same idempotency_key with a DIFFERENT cmd_id -> MUST return original receipt!
    let mut retry_after_restart = env.clone();
    retry_after_restart.cmd_id = "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W9".to_owned();
    let replayed = dispatch_command(&reopened, retry_after_restart)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        replayed.idempotency_replayed,
        "replayed command after restart MUST report idempotency_replayed == true"
    );
    assert_eq!(replayed.cmd_receipt_id, r1.cmd_receipt_id);
    assert_eq!(replayed.committed_at_utc_ms, r1.committed_at_utc_ms);
    assert_eq!(replayed.new_version, r1.new_version);

    // Same idempotency_key with DIFFERENT payload -> HTTP 409 Conflict!
    let mut conflict_env = env;
    conflict_env.cmd_id = "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8WA".to_owned();
    conflict_env.payload_jcs = direction_payload("Sales")?;
    let conflict_err = dispatch_command(&reopened, conflict_env).await;
    assert_eq!(conflict_err.err().map(|e| e.status), Some(409));

    // Wrong hardcoded/old password MUST NOT unlock copied keystore!
    let wrong_pw = open_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_empty_test".to_owned(),
        KeystoreUnlockCredential::master_password("AifinaBootstrap!2026#".to_owned(), false),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await;
    assert_eq!(wrong_pw.err().map(|e| e.status), Some(401));

    let _ = shutdown_graceful(&reopened, 2500).await;

    // 7. Reopen via returned 24-word BIP-39 Recovery Mnemonic MUST succeed!
    let recovered = open_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_empty_test".to_owned(),
        KeystoreUnlockCredential::recovery_mnemonic(
            initialized.recovery_mnemonic_24_words,
            None,
            false,
        ),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(authority_write_mode(&recovered), "ACTIVE_WRITER");
    let _ = shutdown_graceful(&recovered, 2500).await;

    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn bridge_money_dto_matches_the_shared_wire_dto() -> Result<(), String> {
    let bridge = MoneyDto {
        minor: "-1250050".to_owned(),
        currency: "AED".to_owned(),
    };
    let shared = aifina_ports::wire::MoneyDto::from(bridge.clone());
    assert_eq!(
        aifina_core::canonicalize_jcs_string(&bridge).map_err(|e| e.to_string())?,
        aifina_core::canonicalize_jcs_string(&shared).map_err(|e| e.to_string())?
    );
    assert_eq!(MoneyDto::from(shared), bridge);
    Ok(())
}
