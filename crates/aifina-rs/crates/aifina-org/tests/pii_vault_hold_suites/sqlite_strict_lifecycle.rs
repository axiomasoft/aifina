use std::sync::Arc;

use aifina_core::{ActorKind, OrgId, PrefixedUlid};
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    ArchiveReadRequest, BlindIndexFieldKind, CipherSlot, CrashBoundary, CreateSubjectInput,
    DestructionReasonCode, DestructionSlot, HoldBasis, InMemoryExternalRetentionKeyring,
    OperationalReadRequest, PiiVaultError, PiiVaultService, PiiVaultStore, RetentionBasis,
    RetentionHoldRecord, StatutoryArchivePurpose, SubjectCategory, VaultStatus,
};
use aifina_render::TypstDocumentRenderAdapter;
use aifina_store_sqlite::rusqlite::params;
use ed25519_dalek::SigningKey;
use jiff::ToSpan;
use zeroize::Zeroizing;

use crate::pii_vault_hold_helpers::{
    build_sqlite_vault_store, default_operator, default_signer_mode, default_signers, human_authz,
    make_cas as make_custody, now_utc_secs,
};

#[tokio::test]
async fn sqlite_strict_3_subjects_holds_sod10_midnight_utc_and_direct_sql_guards()
-> Result<(), String> {
    let org_id = OrgId::parse("org_01J00000000000000000000101").map_err(|e| e.to_string())?;
    let store = build_sqlite_vault_store(org_id.as_str())?;
    let keyring = Arc::new(InMemoryExternalRetentionKeyring::new());
    let custody = make_custody("sqlite-hold")?;
    let renderer = Arc::new(TypstDocumentRenderAdapter::new());
    let signing_key = SigningKey::from_bytes(&[0x11u8; 32]);
    let vk = signing_key.verifying_key();
    let svc = PiiVaultService::new(
        Arc::clone(&store),
        keyring.clone(),
        renderer,
        custody,
        signing_key,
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

    let bik_v1 = [0x11u8; 32];
    let bik_v2 = [0x22u8; 32];
    let actor_a = "usr_01J00000000000000000000101";
    let actor_b = "usr_01J00000000000000000000102";
    let authz_a = human_authz(&org_id, actor_a, now_secs, true)?;
    let authz_b = human_authz(&org_id, actor_b, now_secs, true)?;

    // Subject 1: Expired CANDIDATE_30D (yesterday -> eligible!)
    let s_cand = "pii_01J00000000000000000000111".to_owned();
    svc.create_subject(CreateSubjectInput {
        org_id: org_id.clone(),
        subject_id: s_cand.clone(),
        party_id: None,
        subject_category: SubjectCategory::Candidate,
        max_retention_basis: RetentionBasis::Candidate30d,
        effective_retain_until: Some(yesterday_iso.clone()),
        active_fz402_hold: false,
        litigation_hold: false,
        core_pii_json: Zeroizing::new(r#"{"fio":"Кандидат Тестовый"}"#.as_bytes().to_vec()),
        operational_pii_json: Zeroizing::new(br#"{"phone":"+79990001122"}"#.to_vec()),
        blind_index_fields: vec![
            (
                BlindIndexFieldKind::PhoneE164,
                Zeroizing::new("+79990001122".to_owned()),
            ),
            (
                BlindIndexFieldKind::EmailNorm,
                Zeroizing::new("cand@example.ru".to_owned()),
            ),
            (
                BlindIndexFieldKind::Snils11,
                Zeroizing::new("112-233-445 95".to_owned()),
            ),
        ],
        kek_version: 1,
        active_biks: vec![(1, Zeroizing::new(bik_v1)), (2, Zeroizing::new(bik_v2))],
        created_at_ms: now_secs * 1000,
        creation_date_utc: yesterday_iso.clone(),
    })
    .await
    .map_err(|e| e.to_string())?;

    // Subject 2: GPH_CONTRACTOR with midnight-UTC equality (`effective_retain_until == today_utc`) -> LOCKED 423!
    let s_gph = "pii_01J00000000000000000000112".to_owned();
    svc.create_subject(CreateSubjectInput {
        org_id: org_id.clone(),
        subject_id: s_gph.clone(),
        party_id: None,
        subject_category: SubjectCategory::GphContractor,
        max_retention_basis: RetentionBasis::Fz402Nk5y,
        effective_retain_until: Some(today_iso.clone()),
        active_fz402_hold: false,
        litigation_hold: false,
        core_pii_json: Zeroizing::new(r#"{"fio":"Подрядчик ГПХ"}"#.as_bytes().to_vec()),
        operational_pii_json: Zeroizing::new(br#"{"phone":"+79990002233"}"#.to_vec()),
        blind_index_fields: vec![(
            BlindIndexFieldKind::PhoneE164,
            Zeroizing::new("+79990002233".to_owned()),
        )],
        kek_version: 1,
        active_biks: vec![(1, Zeroizing::new(bik_v1))],
        created_at_ms: now_secs * 1000,
        creation_date_utc: today_iso.clone(),
    })
    .await
    .map_err(|e| e.to_string())?;

    // Subject 3: EMPLOYEE under 50-year 125-FZ archive (`active_fz402_hold = true`)
    let s_emp = "pii_01J00000000000000000000113".to_owned();
    svc.create_subject(CreateSubjectInput {
        org_id: org_id.clone(),
        subject_id: s_emp.clone(),
        party_id: None,
        subject_category: SubjectCategory::Employee,
        max_retention_basis: RetentionBasis::Fz125Hr50y,
        effective_retain_until: Some("2076-01-01".to_owned()),
        active_fz402_hold: true,
        litigation_hold: false,
        core_pii_json: Zeroizing::new(r#"{"fio":"Сотрудник Архивный"}"#.as_bytes().to_vec()),
        operational_pii_json: Zeroizing::new(
            br#"{"phone":"+79990003344","email":"emp@example.ru"}"#.to_vec(),
        ),
        blind_index_fields: vec![
            (
                BlindIndexFieldKind::Snils11,
                Zeroizing::new("156-573-259 92".to_owned()),
            ),
            (
                BlindIndexFieldKind::PhoneE164,
                Zeroizing::new("+79990003344".to_owned()),
            ),
            (
                BlindIndexFieldKind::EmailNorm,
                Zeroizing::new("emp@example.ru".to_owned()),
            ),
        ],
        kek_version: 1,
        active_biks: vec![(1, Zeroizing::new(bik_v1)), (2, Zeroizing::new(bik_v2))],
        created_at_ms: now_secs * 1000,
        creation_date_utc: today_iso.clone(),
    })
    .await
    .map_err(|e| e.to_string())?;

    // Blocker 3 domain guard: operational contacts (`phone`, `mobilePhone`, `email`, unknown keys,
    // nested contacts) are rejected inside BOTH direct CORE_PII AND explicit `"core"` partition!
    for bad_core in [
        br#"{"fio":"Bad Core","phone":"+79991112233"}"#.as_slice(),
        br#"{"fio":"Bad Core","mobilePhone":"+79991112233"}"#.as_slice(),
        br#"{"fio":"Bad Core","workEmail":"a@b.ru"}"#.as_slice(),
        br#"{"fio":"Bad Core","identityDoc":{"mobilePhone":"+79991112233"}}"#.as_slice(),
        br#"{"fio":"Bad Core","customUnlistedKey":"secret"}"#.as_slice(),
        b"not-valid-json".as_slice(),
    ] {
        assert!(
            svc.create_subject(CreateSubjectInput {
                org_id: org_id.clone(),
                subject_id: "pii_01J00000000000000000000119".to_owned(),
                party_id: None,
                subject_category: SubjectCategory::Candidate,
                max_retention_basis: RetentionBasis::Candidate30d,
                effective_retain_until: Some(today_iso.clone()),
                active_fz402_hold: false,
                litigation_hold: false,
                core_pii_json: Zeroizing::new(bad_core.to_vec()),
                operational_pii_json: Zeroizing::new(b"{}".to_vec()),
                blind_index_fields: vec![],
                kek_version: 1,
                active_biks: vec![],
                created_at_ms: now_secs * 1000,
                creation_date_utc: today_iso.clone(),
            })
            .await
            .is_err(),
            "CORE_PII must enforce strict statutory allowlist for: {}",
            String::from_utf8_lossy(bad_core)
        );
    }
    assert!(
        aifina_org::pii_vault::partition_person_pii_payload_bytes(Some(
            br#"{"core":{"mobilePhone":"+79991112233"}}"#
        ))
        .is_err(),
        "Blocker 3: explicit core sub-object MUST reject non-allowlisted mobilePhone"
    );
    assert!(
        aifina_org::pii_vault::partition_person_pii_payload_bytes(Some(
            br#"{"core":{"fio":"Test","passport":{"contactPhone":"+79991112233"}}}"#
        ))
        .is_err(),
        "Blocker 3: explicit core sub-object MUST reject nested operational contact fields"
    );
    let (part_core, part_opt, part_bi) =
        aifina_org::pii_vault::partition_person_pii_payload_bytes(Some(
            r#"{"core":{"fio":"Иванов Иван"},"mobilePhone":"+79991112233","workEmail":"ivan@example.ru"}"#.as_bytes(),
        ))
        .map_err(|e| e.to_string())?;
    assert!(
        String::from_utf8_lossy(&part_core).contains("Иванов Иван")
            && !String::from_utf8_lossy(&part_core).contains("+79991112233")
            && !String::from_utf8_lossy(&part_core).contains("ivan@example.ru"),
        "Blocker 3: top-level mobilePhone/workEmail must never enter CORE_PII"
    );
    assert!(
        String::from_utf8_lossy(&part_opt).contains("+79991112233")
            && String::from_utf8_lossy(&part_opt).contains("ivan@example.ru")
    );
    assert!(
        part_bi
            .iter()
            .any(|(k, _)| *k == BlindIndexFieldKind::PhoneE164)
            && part_bi
                .iter()
                .any(|(k, _)| *k == BlindIndexFieldKind::EmailNorm)
    );

    // Midnight UTC equality: today_utc == effective_retain_until MUST return 423 with ZERO mutations!
    let mid_err = svc
        .shred_subject_all_keys(
            &authz_a,
            &s_gph,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor_a, None, &vk),
            "cmd_mid",
            None,
        )
        .await
        .err()
        .ok_or("midnight UTC equality MUST be rejected with 423")?;
    assert_eq!(mid_err.to_problem_details().status, 423);
    assert_eq!(
        mid_err.to_problem_details().code,
        "aifina.archive.legal_hold_locked"
    );

    // Explicit ALL_SUBJECT_KEYS on held employee -> 423 with ZERO mutations (OPT key still ACTIVE!).
    let emp_full_err = svc
        .shred_subject_all_keys(
            &authz_a,
            &s_emp,
            DestructionReasonCode::ConsentRevoked215,
            default_signers(actor_a, None, &vk),
            "cmd_e_full",
            None,
        )
        .await
        .err()
        .ok_or("explicit ALL_SUBJECT_KEYS under hold must return 423")?;
    assert_eq!(emp_full_err.to_problem_details().status, 423);
    let (emp_state, emp_keys, _, _) = store
        .load_subject_state(org_id.as_str(), &s_emp)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(emp_state.vault_status, VaultStatus::Active);
    assert!(emp_keys.iter().all(|k| k.active));

    // Consent withdrawal on held employee -> destroys ONLY OPT_OPERATIONAL_DEK, purges PHONE/EMAIL across ALL BIK versions!
    let wd = svc
        .withdraw_consent(
            &authz_a,
            &s_emp,
            default_signers(actor_a, None, &vk),
            "cmd_e_wd",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(wd.subject.vault_status, VaultStatus::RestrictedLegalHold);
    assert_eq!(wd.act.destroyed_slot, DestructionSlot::OptOperationalDek);

    // Verify PHONE_E164 and EMAIL_NORM deleted across BOTH bik_version 1 & 2, while SNILS_11 survives!
    let (rem_opt, rem_snils): (i64, i64) = store.with_conn(|c| {
        let o: i64 = c.query_row(
            "SELECT COUNT(*) FROM pii_vault_blind_index WHERE subject_id = ?1 AND field_kind IN ('PHONE_E164','EMAIL_NORM')",
            params![s_emp], |r| r.get(0),
        ).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let s: i64 = c.query_row(
            "SELECT COUNT(*) FROM pii_vault_blind_index WHERE subject_id = ?1 AND field_kind = 'SNILS_11'",
            params![s_emp], |r| r.get(0),
        ).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        Ok((o, s))
    }).map_err(|e| e.to_string())?;
    assert_eq!(
        rem_opt, 0,
        "operational blind indexes must be purged across ALL bik_versions"
    );
    assert_eq!(
        rem_snils, 2,
        "statutory SNILS index survives under RESTRICTED_LEGAL_HOLD"
    );

    // Ordinary read on RESTRICTED_LEGAL_HOLD -> 403; AI archive read -> 403 ai_execution_forbidden.
    assert!(
        svc.read_subject_pii(
            &authz_a,
            &OperationalReadRequest {
                subject_id: s_emp.clone(),
                cipher_slot: CipherSlot::CorePii,
                correlation_id: "c1".into()
            }
        )
        .await
        .is_err()
    );
    let mut ai_ctx = authz_a.clone();
    ai_ctx.actor_kind = ActorKind::Ai;
    let ai_err = svc
        .read_statutory_archive_pii(
            &ai_ctx,
            &ArchiveReadRequest {
                subject_id: s_emp.clone(),
                statutory_purpose: StatutoryArchivePurpose::Ndfl6Report,
                correlation_id: "c2".into(),
            },
        )
        .await
        .err()
        .ok_or("AI archive read must fail")?;
    assert_eq!(
        ai_err.to_problem_details().code,
        "aifina.auth.ai_execution_forbidden"
    );

    // Fail-closed audit failure denies archive disclosure!
    store.set_inject_audit_failure(true);
    assert!(
        svc.read_statutory_archive_pii(
            &authz_a,
            &ArchiveReadRequest {
                subject_id: s_emp.clone(),
                statutory_purpose: StatutoryArchivePurpose::Ndfl6Report,
                correlation_id: "c3".into()
            }
        )
        .await
        .is_err()
    );
    store.set_inject_audit_failure(false);
    let arch_pt = svc
        .read_statutory_archive_pii(
            &authz_a,
            &ArchiveReadRequest {
                subject_id: s_emp.clone(),
                statutory_purpose: StatutoryArchivePurpose::Ndfl6Report,
                correlation_id: "c4".into(),
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(String::from_utf8_lossy(&arch_pt).contains("Сотрудник Архивный"));

    // Direct SQL guards on SQLite STRICT: premature CORE destroy, retention rollback, slot mismatch, incomplete shred!
    store.with_conn(|c| {
        assert!(c.execute("UPDATE pii_vault_key SET wrapped_dek_blob = NULL, key_state = 'DESTROYED', destroyed_at = 9999 WHERE subject_id = ?1 AND key_slot = 'CORE_STATUTORY_DEK'", params![s_emp]).is_err());
        assert!(c.execute("UPDATE pii_vault_subject SET effective_retain_until = '2020-01-01' WHERE id = ?1", params![s_emp]).is_err());
        assert!(c.execute("UPDATE pii_vault_subject SET vault_status = 'CRYPTO_SHREDDED', shredded_at = 9999 WHERE id = ?1", params![s_cand]).is_err());
        Ok(())
    }).map_err(|e| e.to_string())?;

    // Major 1: release_hold verifies human + MFA, derives actor/year from authz & years from DB row!
    let lit_hold_id = PrefixedUlid::generate("pii")
        .map_err(|e| e.to_string())?
        .to_string();
    svc.register_hold(&RetentionHoldRecord {
        id: lit_hold_id.clone(),
        org_id: org_id.as_str().to_owned(),
        subject_id: s_cand.clone(),
        hold_basis: HoldBasis::LitigationHold,
        hold_ref_id: "case_2026_01".to_owned(),
        retain_years_after_release: 0,
        opened_at: now_secs * 1000,
        released_at: None,
        released_by_actor_id: None,
    })
    .await
    .map_err(|e| e.to_string())?;

    // Unverified/no-MFA release_hold MUST fail!
    let no_mfa_authz = human_authz(&org_id, actor_a, now_secs, false)?;
    assert!(
        svc.release_hold(&no_mfa_authz, &s_cand, &lit_hold_id)
            .await
            .is_err()
    );
    // Release using verified human authz at an earlier release year (2020) so deadline becomes 2021-01-01 (< today)
    // and we can isolate SOD-10 while proving `retain_years_after_release` is derived from the stored hold row!
    let past_secs_2020 = 1_577_836_800i64; // 2020-01-01T00:00:00Z
    let past_authz_a = human_authz(&org_id, actor_a, past_secs_2020, true)?;
    let released_subj = svc
        .release_hold(&past_authz_a, &s_cand, &lit_hold_id)
        .await
        .map_err(|e| e.to_string())?;
    assert!(!released_subj.litigation_hold);
    assert_eq!(
        released_subj.effective_retain_until.as_deref(),
        Some(yesterday_iso.as_str()),
        "monotonic max(yesterday, 2021-01-01) preserves yesterday"
    );

    // Major 1: SOD-10 runs BEFORE committing read fence! After rejection, subject MUST remain readable!
    let sod_err = svc
        .shred_subject_all_keys(
            &authz_a,
            &s_cand,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor_a, None, &vk),
            "cmd_sod10_fail",
            None,
        )
        .await
        .err()
        .ok_or("SOD-10 must block same actor from shredding after releasing litigation hold")?;
    assert!(matches!(sod_err, PiiVaultError::Sod10Violation(_)));
    let (cand_after_sod, _, _, _) = store
        .load_subject_state(org_id.as_str(), &s_cand)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        cand_after_sod.pending_destruction_op_id.is_none(),
        "SOD-10 rejection MUST NOT leave pending_destruction_op_id read fence behind (Major 1)"
    );
    let cand_readable = svc
        .read_subject_pii(
            &authz_b,
            &OperationalReadRequest {
                subject_id: s_cand.clone(),
                cipher_slot: CipherSlot::CorePii,
                correlation_id: "c_after_sod10".into(),
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(String::from_utf8_lossy(&cand_readable).contains("Кандидат Тестовый"));

    // Blocker 4: Once Phase 1 full-shred fence commits (before keyring revocation), a concurrent
    // retention hold MUST be rejected so the shredder can never brick a held archive!
    let fence_crash = svc
        .shred_subject_all_keys(
            &authz_b,
            &s_cand,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor_b, None, &vk),
            "cmd_fence_b4",
            Some(CrashBoundary::AfterFenceBeforeKeyring),
        )
        .await;
    assert!(fence_crash.is_err());
    let late_hold_err = svc
        .register_hold(&RetentionHoldRecord {
            id: PrefixedUlid::generate("pii")
                .map_err(|e| e.to_string())?
                .to_string(),
            org_id: org_id.as_str().to_owned(),
            subject_id: s_cand.clone(),
            hold_basis: HoldBasis::TaxAuditArt8993Hold,
            hold_ref_id: "late_audit_after_fence".to_owned(),
            retain_years_after_release: 5,
            opened_at: now_secs * 1000,
            released_at: None,
            released_by_actor_id: None,
        })
        .await;
    assert!(
        late_hold_err.is_err(),
        "Blocker 4: hold registration MUST be rejected after full-shred fence commits"
    );

    let cand_done = svc
        .shred_subject_all_keys(
            &authz_b,
            &s_cand,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor_b, None, &vk),
            "cmd_sod10_ok",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(cand_done.subject.vault_status, VaultStatus::CryptoShredded);

    // Direct SQL: key recreation, repopulating shredded subject, and INSERT OR REPLACE on WORM act MUST fail!
    store.with_conn(|c| {
        assert!(c.execute("DELETE FROM pii_vault_key WHERE subject_id = ?1", params![s_cand]).is_err());
        assert!(c.execute("INSERT INTO pii_vault_blind_index (id, org_id, subject_id, field_kind, bik_version, hmac_sha256_hex, created_at) VALUES ('pii_01J00000000000000000009999', ?1, ?2, 'SNILS_11', 1, '0000000000000000000000000000000000000000000000000000000000000000', 1000)", params![org_id.as_str(), s_cand]).is_err());
        assert!(c.execute("INSERT OR REPLACE INTO pii_vault_destruction_act (id, org_id, operation_id, act_number, subject_id, destroyed_slot, destroyed_key_sha256, destruction_reason_code, executed_by_actor_id, journal_audit_record_id, retain_act_until, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 'ALL_SUBJECT_KEYS', ?6, 'RETENTION_EXPIRED', 'usr_x', 'aud_x', '2035-01-01', 9999)", params![cand_done.act.id, org_id.as_str(), cand_done.act.operation_id, cand_done.act.act_number, s_cand, cand_done.act.destroyed_key_sha256]).is_err());
        Ok(())
    }).map_err(|e| e.to_string())?;

    Ok(())
}
