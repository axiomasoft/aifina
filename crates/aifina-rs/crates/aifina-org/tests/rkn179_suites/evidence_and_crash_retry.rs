use std::sync::Arc;

use aifina_core::OrgId;
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    BlindIndexFieldKind, CipherSlot, CrashBoundary, CreateSubjectInput, DestructionReasonCode,
    DestructionSlot, ISPDN_IDENTIFIER, InMemoryExternalRetentionKeyring, OperationalReadRequest,
    PiiVaultService, RetentionBasis, Rkn179SignerEvidenceMode, SubjectCategory,
    verify_rkn179_evidence_artifacts,
};
use aifina_render::TypstDocumentRenderAdapter;
use aifina_store_sqlite::rusqlite::params;
use ed25519_dalek::SigningKey;
use jiff::ToSpan;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::pii_vault_hold_helpers::{
    build_sqlite_vault_store, default_operator, default_signer_mode, default_signers, human_authz,
    make_cas, now_utc_secs,
};

#[tokio::test]
async fn rkn179_typst_pdfa_evidence_worm_guard_ledger_hash_and_crash_retry() -> Result<(), String> {
    let org_id = OrgId::parse("org_01J00000000000000000000301").map_err(|e| e.to_string())?;
    let store = build_sqlite_vault_store(org_id.as_str())?;
    // Seed ledger + historical audit rows and hash them BEFORE shredding!
    store
        .with_conn(|c| {
            c.execute_batch(
                "CREATE TABLE fin_journal_entry (id TEXT PRIMARY KEY, org_id TEXT NOT NULL, description TEXT NOT NULL, amount_minor INTEGER NOT NULL) STRICT;
                 INSERT INTO fin_journal_entry VALUES ('jrn_01J00000000000000000000301', 'org_01J00000000000000000000301', 'Accrual #pty_01J00000000000000000000301', 250000);
                 INSERT INTO sys_audit_record (id, created_at, org_id, actor_kind, actor_id, action, object_type, object_id, reason, correlation_id, record_hash)
                 VALUES ('aud_01J00000000000000000000300', 1000, 'org_01J00000000000000000000301', 'human', 'usr_01J00000000000000000000301', 'ledger.entry.post', 'fin_journal_entry', 'jrn_01J00000000000000000000301', 'ok', 'cmd_1', '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef');",
            )
            .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))
        })
        .map_err(|e| e.to_string())?;

    let hash_ledger_and_hist = || -> Result<String, String> {
        store
            .with_conn(|c| {
                let mut h = Sha256::new();
                let l: String = c
                    .query_row("SELECT id || '|' || description || '|' || amount_minor FROM fin_journal_entry", [], |r| r.get(0))
                    .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
                let a: String = c
                    .query_row("SELECT id || '|' || action || '|' || object_id FROM sys_audit_record WHERE id = 'aud_01J00000000000000000000300'", [], |r| r.get(0))
                    .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
                h.update(l.as_bytes());
                h.update(a.as_bytes());
                Ok(hex::encode(h.finalize()))
            })
            .map_err(|e| e.to_string())
    };
    let hash_before = hash_ledger_and_hist()?;

    let keyring = Arc::new(InMemoryExternalRetentionKeyring::new());
    let custody = make_cas("pdfa-crash")?;
    let signing_key = SigningKey::from_bytes(&[0x66u8; 32]);
    let vk = signing_key.verifying_key();
    let svc = PiiVaultService::new(
        Arc::clone(&store),
        keyring,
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
    let actor = "usr_01J00000000000000000000301";
    let authz = human_authz(&org_id, actor, now_secs, true)?;

    let canary_fio = "Сидоров Пётр Николаевич";
    let canary_snils = "112-233-445 95";
    let canary_pass = "4512 345678";
    let subj_id = "pii_01J00000000000000000000311".to_owned();
    svc.create_subject(CreateSubjectInput {
        org_id: org_id.clone(),
        subject_id: subj_id.clone(),
        party_id: None,
        subject_category: SubjectCategory::Candidate,
        max_retention_basis: RetentionBasis::Candidate30d,
        effective_retain_until: Some(yesterday_iso.clone()),
        active_fz402_hold: false,
        litigation_hold: false,
        core_pii_json: Zeroizing::new(
            format!(
                r#"{{"fio":"{canary_fio}","snils":"{canary_snils}","passport":"{canary_pass}"}}"#
            )
            .into_bytes(),
        ),
        operational_pii_json: Zeroizing::new(br#"{"phone":"+79995556677"}"#.to_vec()),
        blind_index_fields: vec![
            (
                BlindIndexFieldKind::Snils11,
                Zeroizing::new(canary_snils.to_owned()),
            ),
            (
                BlindIndexFieldKind::PhoneE164,
                Zeroizing::new("+79995556677".to_owned()),
            ),
        ],
        kek_version: 1,
        active_biks: vec![(1, Zeroizing::new([0x77u8; 32]))],
        created_at_ms: now_secs * 1000,
        creation_date_utc: yesterday_iso.clone(),
    })
    .await
    .map_err(|e| e.to_string())?;

    // Crash & retry at ALL 3 boundaries! Verify read fencing while pending + SINGLE op_id/act/journal!
    for boundary in [
        CrashBoundary::AfterFenceBeforeKeyring,
        CrashBoundary::AfterKeyringBeforeEvidence,
        CrashBoundary::AfterEvidenceBeforeDbCommit,
    ] {
        let err = svc
            .shred_subject_all_keys(
                &authz,
                &subj_id,
                DestructionReasonCode::RetentionExpired,
                default_signers(actor, None, &vk),
                "cmd_crash",
                Some(boundary),
            )
            .await
            .err()
            .ok_or("injected crash boundary MUST return Err")?;
        assert!(err.to_string().contains("injected crash"));
        // Reads MUST be fenced while pending_destruction_op_id is set!
        let fence_err = svc
            .read_subject_pii(
                &authz,
                &OperationalReadRequest {
                    subject_id: subj_id.clone(),
                    cipher_slot: CipherSlot::CorePii,
                    correlation_id: "c_fence".into(),
                },
            )
            .await
            .err()
            .ok_or("read must be fenced while destruction is pending")?;
        assert!(matches!(
            fence_err,
            aifina_org::pii_vault::PiiVaultError::DestructionPendingFence(_)
        ));
    }

    // Final retry succeeds (even across midnight UTC boundary: Major 3!) and commits exactly ONE WORM act and ONE journal event!
    let next_day_authz = human_authz(&org_id, actor, now_secs + 86_400, true)?;
    let done = svc
        .shred_subject_all_keys(
            &next_day_authz,
            &subj_id,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor, None, &vk),
            "cmd_crash",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(done.act.ispdn_identifier, ISPDN_IDENTIFIER);
    assert_eq!(done.act.destroyed_slot, DestructionSlot::AllSubjectKeys);
    assert!(!done.idempotent_replay);

    let evidence = done
        .evidence
        .as_ref()
        .ok_or("expected durable RKN-179 evidence")?;
    verify_rkn179_evidence_artifacts(
        &org_id,
        evidence,
        DestructionSlot::AllSubjectKeys,
        &today_iso,
        custody.as_ref(),
        &signing_key.verifying_key(),
        &[
            canary_fio,
            canary_snils,
            canary_pass,
            "11223344595",
            "4512:345678",
        ],
    )
    .await
    .map_err(|e| e.to_string())?;

    // Deleting locked PDF/A or journal extract from FileCustodyPort MUST fail with 423 Locked!
    let del_err = custody
        .delete_blob(&org_id, &evidence.pdfa_blob_ref)
        .await
        .err()
        .ok_or("WORM-locked RKN-179 PDF/A must reject deletion with 423")?;
    assert_eq!(del_err.status, 423);

    // Exactly 1 WORM act & 1 destruction journal event; WORM UPDATE/DELETE blocked; ledger hash unchanged!
    let (act_cnt, jrn_cnt): (i64, i64) = store
        .with_conn(|c| {
            let a: i64 = c.query_row("SELECT COUNT(*) FROM pii_destruction_act WHERE subject_id = ?1", params![subj_id], |r| r.get(0)).map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
            let j: i64 = c.query_row("SELECT COUNT(*) FROM sys_audit_record WHERE object_id = ?1 AND action = 'pii.subject.destroyed'", params![subj_id], |r| r.get(0)).map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
            assert!(c.execute("UPDATE pii_vault_destruction_act SET act_number = 'HACK' WHERE subject_id = ?1", params![subj_id]).is_err());
            assert!(c.execute("DELETE FROM pii_vault_destruction_act WHERE subject_id = ?1", params![subj_id]).is_err());
            Ok((a, j))
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(act_cnt, 1, "crash/retry MUST produce exactly 1 WORM act");
    assert_eq!(
        jrn_cnt, 1,
        "crash/retry MUST produce exactly 1 journal event"
    );
    assert_eq!(
        hash_before,
        hash_ledger_and_hist()?,
        "existing ledger & audit SHA-256 MUST be byte-identical"
    );

    // Verify ControlledSignedOriginalWithCommissionNames mode works explicitly when enabled.
    let ctrl_keyring = Arc::new(InMemoryExternalRetentionKeyring::new());
    let ctrl_svc = PiiVaultService::new(
        Arc::clone(&store),
        ctrl_keyring.clone(),
        Arc::new(TypstDocumentRenderAdapter::new()),
        Arc::clone(&custody),
        signing_key.clone(),
        default_operator(),
        None,
        Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames,
    );
    let s_part = "pii_01J00000000000000000000312".to_owned();
    ctrl_svc
        .create_subject(CreateSubjectInput {
            org_id: org_id.clone(),
            subject_id: s_part.clone(),
            party_id: None,
            subject_category: SubjectCategory::Employee,
            max_retention_basis: RetentionBasis::Fz125Hr50y,
            effective_retain_until: Some("2076-01-01".to_owned()),
            active_fz402_hold: true,
            litigation_hold: false,
            core_pii_json: Zeroizing::new(r#"{"fio":"Архивный Субъект"}"#.as_bytes().to_vec()),
            operational_pii_json: Zeroizing::new(br#"{"phone":"+79991110099"}"#.to_vec()),
            blind_index_fields: vec![],
            kek_version: 1,
            active_biks: vec![],
            created_at_ms: now_secs * 1000,
            creation_date_utc: today_iso.clone(),
        })
        .await
        .map_err(|e| e.to_string())?;
    let part_done = ctrl_svc
        .withdraw_consent(
            &authz,
            &s_part,
            default_signers(actor, Some("Председатель Комиссии А.А."), &vk),
            "cmd_part",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    let part_ev = part_done
        .evidence
        .as_ref()
        .ok_or("expected partial evidence")?;
    verify_rkn179_evidence_artifacts(
        &org_id,
        part_ev,
        DestructionSlot::OptOperationalDek,
        &today_iso,
        custody.as_ref(),
        &signing_key.verifying_key(),
        &["Архивный Субъект"],
    )
    .await
    .map_err(|e| e.to_string())?;

    // Major 2: Cross-scope recovery isolation — a pending partial `OPT_OPERATIONAL_DEK` op
    // crashed after evidence custody MUST NOT be hijacked by a full `ALL_SUBJECT_KEYS` request!
    let s_scope = "pii_01J00000000000000000000313".to_owned();
    ctrl_svc
        .create_subject(CreateSubjectInput {
            org_id: org_id.clone(),
            subject_id: s_scope.clone(),
            party_id: None,
            subject_category: SubjectCategory::Candidate,
            max_retention_basis: RetentionBasis::Candidate30d,
            effective_retain_until: Some(yesterday_iso.clone()),
            active_fz402_hold: true,
            litigation_hold: false,
            core_pii_json: Zeroizing::new(r#"{"fio":"Скоуп Тест"}"#.as_bytes().to_vec()),
            operational_pii_json: Zeroizing::new(br#"{"phone":"+79991110088"}"#.to_vec()),
            blind_index_fields: vec![],
            kek_version: 1,
            active_biks: vec![],
            created_at_ms: now_secs * 1000,
            creation_date_utc: yesterday_iso.clone(),
        })
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        ctrl_svc
            .withdraw_consent(
                &authz,
                &s_scope,
                default_signers(actor, Some("Председатель Комиссии А.А."), &vk),
                "cmd_scope_part",
                Some(CrashBoundary::AfterEvidenceBeforeDbCommit),
            )
            .await
            .is_err()
    );
    // Clear the 402-FZ hold flag so full shred would be retention-eligible, then attempt full shred:
    // MUST reject cross-scope reuse of the pending partial `OPT_OPERATIONAL_DEK` op!
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE pii_vault_subject SET active_fz402_hold = 0 WHERE id = ?1",
                params![s_scope],
            )
            .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let cross_scope_err = ctrl_svc
        .shred_subject_all_keys(
            &authz,
            &s_scope,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor, Some("Председатель Комиссии А.А."), &vk),
            "cmd_scope_hijack",
            None,
        )
        .await;
    assert!(
        cross_scope_err.is_err(),
        "Major 2: full shred MUST NOT reuse pending partial OPT_OPERATIONAL_DEK evidence"
    );
    // Re-set hold briefly so `withdraw_consent` targets `OPT_OPERATIONAL_DEK` and completes cleanly,
    // then clear hold and execute full shred with its own distinct `operation_id`!
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE pii_vault_subject SET active_fz402_hold = 1 WHERE id = ?1",
                params![s_scope],
            )
            .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let part_fin = ctrl_svc
        .withdraw_consent(
            &authz,
            &s_scope,
            default_signers(actor, Some("Председатель Комиссии А.А."), &vk),
            "cmd_scope_part",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        part_fin.act.destroyed_slot,
        DestructionSlot::OptOperationalDek
    );
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE pii_vault_subject SET active_fz402_hold = 0 WHERE id = ?1",
                params![s_scope],
            )
            .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let full_fin = ctrl_svc
        .shred_subject_all_keys(
            &authz,
            &s_scope,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor, Some("Председатель Комиссии А.А."), &vk),
            "cmd_scope_full",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(full_fin.act.destroyed_slot, DestructionSlot::AllSubjectKeys);
    assert_ne!(
        part_fin.act.operation_id, full_fin.act.operation_id,
        "full shred MUST allocate its own distinct operation_id and RKN-179 evidence"
    );

    // Blocker 7: Fabricated placeholder thumbprints (like `CERT-UKEP-...`) MUST be rejected!
    let fake_signer = vec![aifina_org::pii_vault::Rkn179Signer {
        actor_id: actor.to_owned(),
        position: "Ответственный".to_owned(),
        controlled_pdf_display_name: Some("Имя".to_owned()),
        certificate_thumbprint: format!("CERT-UKEP-{actor}"),
    }];
    let s_fake = "pii_01J00000000000000000000314".to_owned();
    ctrl_svc
        .create_subject(CreateSubjectInput {
            org_id: org_id.clone(),
            subject_id: s_fake.clone(),
            party_id: None,
            subject_category: SubjectCategory::Candidate,
            max_retention_basis: RetentionBasis::Candidate30d,
            effective_retain_until: Some(yesterday_iso),
            active_fz402_hold: false,
            litigation_hold: false,
            core_pii_json: Zeroizing::new(r#"{"fio":"Фейк Серт"}"#.as_bytes().to_vec()),
            operational_pii_json: Zeroizing::new(b"{}".to_vec()),
            blind_index_fields: vec![],
            kek_version: 1,
            active_biks: vec![],
            created_at_ms: now_secs * 1000,
            creation_date_utc: today_iso,
        })
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        ctrl_svc
            .shred_subject_all_keys(
                &authz,
                &s_fake,
                DestructionReasonCode::RetentionExpired,
                fake_signer,
                "cmd_fake_cert",
                None,
            )
            .await
            .is_err(),
        "Blocker 7: fabricated CERT-UKEP-* thumbprint MUST be rejected"
    );

    // Blocker 6: Write-ahead external WORM history ordering invariant!
    // 1) If external WORM sink fails BEFORE Phase 4 DB commit, DB MUST NOT commit destruction!
    use aifina_org::pii_vault::{PiiVaultStore as _, VaultStatus};
    struct FailingWormSink;
    impl aifina_org::pii_vault::WormDestructionHistorySink for FailingWormSink {
        fn append_and_fsync_act(
            &self,
            _act: &aifina_org::pii_vault::DestructionActRecord,
            _journal_payload_jcs: &str,
            _verified_through_utc_ms: i64,
        ) -> Result<(), aifina_org::pii_vault::PiiVaultError> {
            Err(
                aifina_org::pii_vault::PiiVaultError::WormHistoryUnverifiable(
                    "injected WORM fsync failure".to_owned(),
                ),
            )
        }
    }

    let failing_worm_svc = PiiVaultService::new(
        Arc::clone(&store),
        ctrl_keyring.clone(),
        Arc::new(TypstDocumentRenderAdapter::new()),
        Arc::clone(&custody),
        signing_key.clone(),
        default_operator(),
        None,
        Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames,
    )
    .with_worm_sink(Arc::new(FailingWormSink));

    assert!(
        failing_worm_svc
            .shred_subject_all_keys(
                &authz,
                &s_fake,
                DestructionReasonCode::RetentionExpired,
                default_signers(actor, Some("Председатель Комиссии А.А."), &vk),
                "cmd_worm_fail_before_db",
                None,
            )
            .await
            .is_err(),
        "Blocker 6: failing write-ahead WORM sink MUST abort before Phase 4 DB commit"
    );
    let (still_uncommitted, _, _, _) = store
        .load_subject_state(org_id.as_str(), &s_fake)
        .await
        .map_err(|e| e.to_string())?;
    assert_ne!(
        still_uncommitted.vault_status,
        VaultStatus::CryptoShredded,
        "Blocker 6: DB MUST remain uncommitted when write-ahead WORM append fails"
    );
    assert!(
        store
            .load_destruction_act(org_id.as_str(), &s_fake, DestructionSlot::AllSubjectKeys)
            .await
            .map_err(|e| e.to_string())?
            .is_none(),
        "Blocker 6: NO destruction act row may be committed when WORM append fails"
    );

    // 2) Crash AFTER write-ahead WORM append+fsync (Phase 3.5) and BEFORE Phase 4 DB commit:
    //    external WORM history ALREADY has the signed act, and replay at cutoff=0 finishes DB destruction!
    let worm_recorded: Arc<
        std::sync::Mutex<Vec<(aifina_org::pii_vault::DestructionActRecord, String, i64)>>,
    > = Arc::new(std::sync::Mutex::new(Vec::new()));
    struct RecordingWormSink(
        Arc<std::sync::Mutex<Vec<(aifina_org::pii_vault::DestructionActRecord, String, i64)>>>,
    );
    impl aifina_org::pii_vault::WormDestructionHistorySink for RecordingWormSink {
        fn append_and_fsync_act(
            &self,
            act: &aifina_org::pii_vault::DestructionActRecord,
            journal_payload_jcs: &str,
            verified_through_utc_ms: i64,
        ) -> Result<(), aifina_org::pii_vault::PiiVaultError> {
            let mut g = self.0.lock().map_err(|_| {
                aifina_org::pii_vault::PiiVaultError::Storage("recording lock poisoned".to_owned())
            })?;
            g.push((
                act.clone(),
                journal_payload_jcs.to_owned(),
                verified_through_utc_ms,
            ));
            Ok(())
        }
    }
    let rec_worm_svc = PiiVaultService::new(
        Arc::clone(&store),
        ctrl_keyring.clone(),
        Arc::new(TypstDocumentRenderAdapter::new()),
        Arc::clone(&custody),
        signing_key.clone(),
        default_operator(),
        None,
        Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames,
    )
    .with_worm_sink(Arc::new(RecordingWormSink(Arc::clone(&worm_recorded))));

    assert!(
        rec_worm_svc
            .shred_subject_all_keys(
                &authz,
                &s_fake,
                DestructionReasonCode::RetentionExpired,
                default_signers(actor, Some("Председатель Комиссии А.А."), &vk),
                "cmd_worm_crash_after_fsync",
                Some(CrashBoundary::AfterWormBeforeDbCommit),
            )
            .await
            .is_err()
    );
    let recorded_entries = worm_recorded
        .lock()
        .map_err(|_| "recording lock poisoned".to_owned())?
        .clone();
    assert_eq!(
        recorded_entries.len(),
        1,
        "Blocker 6: external WORM history MUST contain the act before DB commit"
    );
    let mut all_acts: Vec<(aifina_org::pii_vault::DestructionActRecord, String)> = store
        .list_committed_destruction_acts(org_id.as_str())
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|a| (a, "{}".to_owned()))
        .collect();
    let max_ts = recorded_entries[0].2;
    all_acts.push((recorded_entries[0].0.clone(), recorded_entries[0].1.clone()));
    let signed_history =
        aifina_org::pii_vault::SignedWormActHistory::build_signed(max_ts, &all_acts, &signing_key)
            .map_err(|e| e.to_string())?;
    let rep = aifina_org::pii_vault::reapply_post_cutoff_destruction_acts(
        store.as_ref(),
        ctrl_keyring.as_ref(),
        org_id.as_str(),
        0,
        Some(&signed_history),
        &vk,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        rep.reapplied_count, 1,
        "Blocker 6: replay MUST complete the pre-commit WORM act on DB recovery"
    );
    let (shredded_after_replay, _, _, _) = store
        .load_subject_state(org_id.as_str(), &s_fake)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        shredded_after_replay.vault_status,
        VaultStatus::CryptoShredded
    );
    Ok(())
}
