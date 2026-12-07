use std::sync::Arc;

use aifina_core::{CommandReceiptId, OrgId, TenantCtx};
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    ArchiveReadRequest, BlindIndexFieldKind, CipherSlot, CreateSubjectInput, DestructionReasonCode,
    InMemoryExternalRetentionKeyring, OperationalReadRequest, PII_LEAK_VIOLATION_CODE,
    PiiLedgerSanitizerMiddleware, PiiVaultService, PiiVaultStore, RetentionBasis,
    SignedWormActHistory, StatutoryArchivePurpose, SubjectCategory, VaultStatus,
    export_pii_vault_bundle, import_pii_vault_bundle_and_reapply,
    reapply_post_cutoff_destruction_acts,
};
use aifina_org::{SQLITE_STRICT_HIERARCHY_DDL, SQLITE_STRICT_PII_VAULT_DDL};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_render::TypstDocumentRenderAdapter;
use aifina_store_sqlite::encrypted_vacuum_backup::{
    BackupBundleInputs, create_backup_archive, restore_and_verify_backup,
};
use aifina_store_sqlite::os_secret_store::InMemoryOsSecretStore;
use aifina_store_sqlite::pii_vault_sqlite::SqlitePiiVaultStore;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use aifina_store_sqlite::three_slot_keystore::{
    FileExternalRetentionKeyring, ThreeSlotKeystoreFile,
};
use ed25519_dalek::SigningKey;
use jiff::ToSpan;
use serde_json::json;

use crate::pii_vault_hold_helpers::{
    build_sqlite_vault_store, default_operator, default_signer_mode, default_signers, human_authz,
    make_cas, now_utc_secs, test_human_tenant_ctx,
};

struct RecordingBus;
impl CommandBus for RecordingBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::from_parts(1_760_000_000_000, 0, 1),
                status_code: 200,
                data: cmd.payload,
                idempotency_replayed: false,
            })
        })
    }
}

#[tokio::test]
async fn ledger_sanitizer_middleware_and_ai_forbidden_guard() -> Result<(), String> {
    let bus = PiiLedgerSanitizerMiddleware::new(Arc::new(RecordingBus));
    let ctx = test_human_tenant_ctx(
        "ten_01J00000000000000000000301",
        "org_01J00000000000000000000301",
        "usr_01J00000000000000000000301",
    )?;

    // Passport, SNILS, and FIO in description -> 422 without echoing raw PII value!
    for (leak_label, raw_val) in [
        ("passport", "4512 345678"),
        ("snils", "112-233-445 95"),
        ("fio", "Петров Сергей Владимирович"),
    ] {
        let err = bus
            .dispatch(
                &ctx,
                CommandEnvelope {
                    command_key: "ledger.post_manual_memo".to_owned(),
                    idempotency_key: format!("idem_leak_{leak_label}_0001"),
                    payload: json!({ "description": format!("Оплата {raw_val} за услуги") }),
                },
            )
            .await
            .err()
            .ok_or("leaking PII must be rejected with 422")?;
        assert_eq!(err.status, 422);
        assert!(
            err.violations
                .iter()
                .any(|v| v.code == PII_LEAK_VIOLATION_CODE)
        );
        let jcs = aifina_core::canonicalize_jcs_string(&err).map_err(|e| e.to_string())?;
        assert!(
            !jcs.contains(raw_val),
            "RFC 9457 error MUST NOT echo leaking PII value"
        );
    }

    // Person party upsert forces surrogate name `Физлицо #<party_id>`.
    let pty_res = bus
        .dispatch(
            &ctx,
            CommandEnvelope {
                command_key: "org.party.upsert".to_owned(),
                idempotency_key: "idem_party_person_0001".to_owned(),
                payload: json!({
                    "partyId": "pty_01J00000000000000000000333",
                    "kind": "person",
                    "name": "Иванов Иван Иванович",
                    "piiPayload": { "fio": "Иванов Иван Иванович" }
                }),
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        pty_res.data["name"],
        "Физлицо #pty_01J00000000000000000000333"
    );
    Ok(())
}

#[tokio::test]
async fn backup_restore_and_bundle_import_reapply_partial_and_full_acts_fail_closed()
-> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("aifina-p25-backup-replay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db_dir = dir.join("live_db");
    let staging_dir = dir.join("staging");
    let restore_dir = dir.join("restored");
    std::fs::create_dir_all(&db_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&staging_dir).map_err(|e| e.to_string())?;

    let os_vault = InMemoryOsSecretStore::default();
    let (ks, bundle_keys, _mnemonic) =
        ThreeSlotKeystoreFile::initialize_new("db_p25", b"StrongPass!2026", &os_vault)
            .map_err(|e| e.to_string())?;
    let ks_path = db_dir.join("db.aifina.keystore");
    ks.write_atomic_jcs(&ks_path).map_err(|e| e.to_string())?;

    let kr_path = dir.join("external_keyring/retention.jcs");
    let keyring = Arc::new(
        FileExternalRetentionKeyring::open_outside_db_dir(kr_path, &db_dir)
            .map_err(|e| e.to_string())?,
    );
    let dek = bundle_keys.dek_zeroizing();
    let db_path = db_dir.join("db.aifina");
    let (conn, _guard) = open_hardened_connection(
        &db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_STRICT_HIERARCHY_DDL)
        .map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_STRICT_PII_VAULT_DDL)
        .map_err(|e| e.to_string())?;

    let org_id = OrgId::parse("org_01J00000000000000000000401").map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO core_organization (id, created_at, name, country_jurisdiction_id, functional_currency) VALUES (?1, 1000, 'Backup Org', 'RU', 'RUB')",
        [org_id.as_str()],
    ).map_err(|e| e.to_string())?;

    let live_store = Arc::new(SqlitePiiVaultStore::new(conn).map_err(|e| e.to_string())?);
    let custody = make_cas("backup-replay")?;
    let signing_key = SigningKey::from_bytes(&[0x88u8; 32]);
    let svc = PiiVaultService::new(
        Arc::clone(&live_store),
        keyring.clone(),
        Arc::new(TypstDocumentRenderAdapter::new()),
        Arc::clone(&custody),
        signing_key.clone(),
        default_operator(),
        None,
        default_signer_mode(),
    );

    let now_secs = now_utc_secs();
    let today_iso = utc_date_from_epoch_secs(now_secs);
    let yesterday_iso = today_iso
        .parse::<jiff::civil::Date>()
        .map_err(|e| e.to_string())?
        .checked_sub(1.day())
        .map_err(|e| e.to_string())?
        .to_string();
    let actor = "usr_01J00000000000000000000401";
    let authz = human_authz(&org_id, actor, now_secs, true)?;

    // Seed 3 subjects: s_full (will be fully shredded), s_part (will be partially withdrawn), s_ctrl (unaffected control!)
    let s_full = "pii_01J00000000000000000000411".to_owned();
    let s_part = "pii_01J00000000000000000000412".to_owned();
    let s_ctrl = "pii_01J00000000000000000000413".to_owned();
    for (sid, retain, fz_hold, phone) in [
        (&s_full, yesterday_iso.as_str(), false, "+79994440001"),
        (&s_part, "2076-01-01", true, "+79994440002"),
        (&s_ctrl, "2076-01-01", true, "+79994440003"),
    ] {
        svc.create_subject(CreateSubjectInput {
            org_id: org_id.clone(),
            subject_id: sid.clone(),
            party_id: None,
            subject_category: SubjectCategory::Employee,
            max_retention_basis: RetentionBasis::Fz402Nk5y,
            effective_retain_until: Some(retain.to_owned()),
            active_fz402_hold: fz_hold,
            litigation_hold: false,
            core_pii_json: format!(r#"{{"subject":"{sid}","core":"secret"}}"#).into_bytes(),
            operational_pii_json: format!(r#"{{"phone":"{phone}"}}"#).into_bytes(),
            blind_index_fields: vec![(BlindIndexFieldKind::PhoneE164, phone.to_owned())],
            kek_version: 1,
            active_biks: vec![(1, [0x99u8; 32])],
            created_at_ms: now_secs * 1000,
            creation_date_utc: today_iso.clone(),
        })
        .await
        .map_err(|e| e.to_string())?;
    }

    // Take `.aifina-backup` BEFORE shredding (so backup contains all 3 subjects active & unshredded!).
    let archive_path = dir.join("pre_shred.aifina-backup");
    live_store
        .with_conn(|c| {
            create_backup_archive(
                c,
                &dek,
                &archive_path,
                &staging_dir,
                &BackupBundleInputs {
                    keystore_path: &ks_path,
                    cas_sha256_dir: None,
                    regcontent_dir: None,
                    tuf_state_jcs: br#"{}"#,
                    external_receipts_ledger_jcs: br#"{}"#,
                },
            )
            .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;

    // Export a pre-shred `pii_vault_bundle` for ModeMigration import replay test too!
    let target_keyring = Arc::new(InMemoryExternalRetentionKeyring::new());
    let exported_bundle = export_pii_vault_bundle(
        live_store.as_ref(),
        keyring.as_ref(),
        target_keyring.as_ref(),
        org_id.as_str(),
        &[s_full.clone(), s_part.clone(), s_ctrl.clone()],
        now_secs * 1000,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Now perform BOTH full shred (s_full) AND partial consent withdrawal (s_part) AFTER backup!
    let out_full = svc
        .shred_subject_all_keys(
            &authz,
            &s_full,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor, None),
            "cmd_r1",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    let out_part = svc
        .withdraw_consent(
            &authz,
            &s_part,
            default_signers(actor, None),
            "cmd_r2",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;

    let trusted_cutoff_ms = (now_secs + 10) * 1000;
    let worm_history = SignedWormActHistory::build_signed(
        trusted_cutoff_ms,
        &[
            (
                out_full.act.clone(),
                out_full
                    .evidence
                    .as_ref()
                    .map_or_else(String::new, |e| e.journal_extract_jcs.clone()),
            ),
            (
                out_part.act.clone(),
                out_part
                    .evidence
                    .as_ref()
                    .map_or_else(String::new, |e| e.journal_extract_jcs.clone()),
            ),
        ],
        &signing_key,
    )
    .map_err(|e| e.to_string())?;

    // Restore old `.aifina-backup` (where s_full & s_part were still ACTIVE!).
    let restored =
        restore_and_verify_backup(&archive_path, &restore_dir, &dek).map_err(|e| e.to_string())?;
    let (restored_conn, _rguard) = open_hardened_connection(
        &restored.restored_db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let restored_store =
        Arc::new(SqlitePiiVaultStore::new(restored_conn).map_err(|e| e.to_string())?);

    // Fail-closed: missing OR stale WORM history keeps service CLOSED!
    assert!(
        reapply_post_cutoff_destruction_acts(
            restored_store.as_ref(),
            keyring.as_ref(),
            org_id.as_str(),
            trusted_cutoff_ms,
            None,
            &signing_key.verifying_key()
        )
        .await
        .is_err()
    );
    assert!(
        reapply_post_cutoff_destruction_acts(
            restored_store.as_ref(),
            keyring.as_ref(),
            org_id.as_str(),
            trusted_cutoff_ms + 5_000,
            Some(&worm_history),
            &signing_key.verifying_key()
        )
        .await
        .is_err()
    );

    // Valid replay pass #1 remediates BOTH s_full & s_part; pass #2 is 100% idempotent no-op!
    let rep1 = reapply_post_cutoff_destruction_acts(
        restored_store.as_ref(),
        keyring.as_ref(),
        org_id.as_str(),
        trusted_cutoff_ms,
        Some(&worm_history),
        &signing_key.verifying_key(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(rep1.reapplied_count, 2);
    let rep2 = reapply_post_cutoff_destruction_acts(
        restored_store.as_ref(),
        keyring.as_ref(),
        org_id.as_str(),
        trusted_cutoff_ms,
        Some(&worm_history),
        &signing_key.verifying_key(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(rep2.reapplied_count, 0);
    assert_eq!(rep2.already_applied_count, 2);

    // Verify restored DB: s_full is CRYPTO_SHREDDED, s_part is RESTRICTED_LEGAL_HOLD (core readable via archive),
    // and unaffected control subject s_ctrl decrypts cleanly!
    let restored_svc = PiiVaultService::new(
        Arc::clone(&restored_store),
        keyring.clone(),
        Arc::new(TypstDocumentRenderAdapter::new()),
        Arc::clone(&custody),
        signing_key.clone(),
        default_operator(),
        None,
        default_signer_mode(),
    );
    let (rf, _, _, _) = restored_store
        .load_subject_state(org_id.as_str(), &s_full)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(rf.vault_status, VaultStatus::CryptoShredded);
    let (rp, _, _, _) = restored_store
        .load_subject_state(org_id.as_str(), &s_part)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(rp.vault_status, VaultStatus::RestrictedLegalHold);
    assert!(
        restored_svc
            .read_statutory_archive_pii(
                &authz,
                &ArchiveReadRequest {
                    subject_id: s_part.clone(),
                    statutory_purpose: StatutoryArchivePurpose::Ndfl6Report,
                    correlation_id: "c_rp".into()
                }
            )
            .await
            .is_ok()
    );
    let ctrl_pt = restored_svc
        .read_subject_pii(
            &authz,
            &OperationalReadRequest {
                subject_id: s_ctrl.clone(),
                cipher_slot: CipherSlot::OperationalPii,
                correlation_id: "c_ctrl".into(),
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(String::from_utf8_lossy(&ctrl_pt).contains("+79994440003"));

    // Also test `pii_vault_bundle` import fail-closed & replay!
    let import_store = build_sqlite_vault_store(org_id.as_str())?;
    assert!(
        import_pii_vault_bundle_and_reapply(
            import_store.as_ref(),
            target_keyring.as_ref(),
            &exported_bundle,
            trusted_cutoff_ms,
            None,
            &signing_key.verifying_key()
        )
        .await
        .is_err()
    );
    let imp_rep = import_pii_vault_bundle_and_reapply(
        import_store.as_ref(),
        target_keyring.as_ref(),
        &exported_bundle,
        trusted_cutoff_ms,
        Some(&worm_history),
        &signing_key.verifying_key(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(imp_rep.reapplied_count, 2);

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
