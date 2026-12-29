use std::sync::Arc;

use ed25519_dalek::SigningKey;
use jiff::ToSpan;
use aifina_core::{OrgId, PrefixedUlid};
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    BlindIndexFieldKind, CrashBoundary, CreateSubjectInput, DestructionReasonCode, HoldBasis,
    InMemoryExternalRetentionKeyring, PiiVaultService, PiiVaultStore, RetentionBasis,
    RetentionHoldRecord, SubjectCategory, VaultStatus,
};
use aifina_render::TypstDocumentRenderAdapter;
use aifina_store_pg::{PgPiiVaultStore, TenantPrologueCtx, TenantTx, TenantTxPrologue};
use zeroize::Zeroizing;

use crate::pii_vault_hold_helpers::{
    bootstrap_pg19_pii_vault, default_operator, default_signer_mode, default_signers, human_authz,
    make_cas as make_custody, now_utc_secs, seed_pg_org, shared_pg19_pii,
    storage_guards::{PgGuardCheckCtx, verify_pg19_worm_view_and_slot_guards},
};

#[tokio::test]
async fn pg19_force_rls_cross_tenant_direct_sql_and_concurrent_hold_serialization()
-> Result<(), String> {
    let pg = shared_pg19_pii()?;
    let (su, rt) = bootstrap_pg19_pii_vault(&pg).await?;
    let ten_id = "ten_01J00000000000000000000201";
    let org_a = OrgId::parse("org_01J00000000000000000000201").map_err(|e| e.to_string())?;
    let org_b = OrgId::parse("org_01J00000000000000000000202").map_err(|e| e.to_string())?;
    seed_pg_org(&su, org_a.as_str(), ten_id).await?;
    seed_pg_org(&su, org_b.as_str(), ten_id).await?;

    let actor_a = "usr_01J00000000000000000000201";
    let store_a = Arc::new(PgPiiVaultStore::new(
        rt.clone(),
        ten_id,
        actor_a,
        "owner",
        1,
    ));
    let store_b = Arc::new(PgPiiVaultStore::new(
        rt.clone(),
        ten_id,
        actor_a,
        "owner",
        1,
    ));
    let keyring = Arc::new(InMemoryExternalRetentionKeyring::new());
    let custody = make_custody("pg19-hold")?;
    let signing_key = SigningKey::from_bytes(&[0x22u8; 32]);
    let vk = signing_key.verifying_key();
    let svc_a = PiiVaultService::new(
        Arc::clone(&store_a),
        keyring,
        Arc::new(TypstDocumentRenderAdapter::new()),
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
    let authz_a = human_authz(&org_a, actor_a, now_secs, true)?;

    // Create held subject + expired subject in org_a via application role `aifina_runtime`!
    let s_held = "pii_01J00000000000000000000211".to_owned();
    let s_race = "pii_01J00000000000000000000212".to_owned();
    for (sid, retain, fz_hold, phone) in [
        (&s_held, "2076-01-01", true, "+79991112233"),
        (&s_race, yesterday_iso.as_str(), false, "+79991112244"),
    ] {
        svc_a
            .create_subject(CreateSubjectInput {
                org_id: org_a.clone(),
                subject_id: sid.clone(),
                party_id: None,
                subject_category: SubjectCategory::Employee,
                max_retention_basis: RetentionBasis::Fz402Nk5y,
                effective_retain_until: Some(retain.to_owned()),
                active_statutory_hold: fz_hold,
                litigation_hold: false,
                core_pii_json: Zeroizing::new(r#"{"fio":"ПГ Тестовый"}"#.as_bytes().to_vec()),
                operational_pii_json: Zeroizing::new(
                    format!(r#"{{"phone":"{phone}"}}"#).into_bytes(),
                ),
                blind_index_fields: vec![(
                    BlindIndexFieldKind::PhoneE164,
                    Zeroizing::new(phone.to_owned()),
                )],
                kek_version: 1,
                active_index_keys: vec![(1, Zeroizing::new([0x44u8; 32]))],
                created_at_ms: now_secs * 1000,
                creation_date_utc: today_iso.clone(),
            })
            .await
            .map_err(|e| e.to_string())?;
    }

    // Cross-tenant isolation through application role (`aifina_runtime` under FORCE RLS): org_b sees 0 rows!
    assert!(
        store_b
            .load_subject_state(org_b.as_str(), &s_held)
            .await
            .is_err()
    );

    // Direct SQL through `aifina_runtime`: premature CORE DEK destroy & TRUNCATE on act MUST be rejected!
    {
        let mut tx = TenantTx::begin(
            &rt,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.as_str().to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let res = sqlx::query(
            "UPDATE public.pii_vault_key SET wrapped_dek_blob = NULL, key_state = 'DESTROYED', destroyed_at = 9999
             WHERE org_id = $1 AND subject_id = $2 AND key_slot = 'CORE_STATUTORY_DEK'",
        ).bind(org_a.as_str()).bind(&s_held).execute(tx.conn()).await;
        assert!(
            res.is_err(),
            "PG19 trigger must block premature CORE_STATUTORY_DEK destruction"
        );
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    // Concurrent PG `FOR UPDATE` hold registration vs shred attempt on `s_race`:
    // Hold TX locks `s_race FOR UPDATE` first, inserts open Art. 89 tax audit hold, sets `active_fz402_hold=TRUE`, commits.
    // Concurrent shredder blocks on `FOR UPDATE`, then observes the newly committed hold and returns 423!
    let rt_hold = rt.clone();
    let org_a_s = org_a.as_str().to_owned();
    let s_race_hold = s_race.clone();
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
    let hold_task = tokio::spawn(async move {
        let mut tx = TenantTx::begin(
            &rt_hold,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a_s.clone(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "SELECT id FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(&org_a_s)
        .bind(&s_race_hold)
        .fetch_one(tx.conn())
        .await
        .map_err(|e| e.to_string())?;
        let _ = locked_tx.send(());
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        sqlx::query(
            "INSERT INTO public.pii_vault_retention_hold (id, org_id, subject_id, hold_basis, hold_ref_id, retain_years_after_release, opened_at)
             VALUES ('pii_01J00000000000000000000299', $1, $2, 'TAX_AUDIT_ART89_93_HOLD', 'audit_2026', 5, 1000)",
        ).bind(&org_a_s).bind(&s_race_hold).execute(tx.conn()).await.map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.pii_vault_subject SET active_fz402_hold = TRUE WHERE org_id = $1 AND id = $2")
            .bind(&org_a_s).bind(&s_race_hold).execute(tx.conn()).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    });

    locked_rx.await.map_err(|e| e.to_string())?;
    let shred_res = svc_a
        .shred_subject_all_keys(
            &authz_a,
            &s_race,
            DestructionReasonCode::RetentionExpired,
            default_signers(actor_a, None, &vk),
            "cmd_race",
            None,
        )
        .await;
    hold_task.await.map_err(|e| e.to_string())??;
    let race_err = shred_res
        .err()
        .ok_or("concurrent hold registration MUST serialize and block shred with 423")?;
    assert_eq!(race_err.to_problem_details_with_prefix("aifina").status, 423);
    assert_eq!(
        race_err.to_problem_details_with_prefix("aifina").code,
        "aifina.archive.legal_hold_locked"
    );

    // Blocker 4 on PG 19: Once Phase 1 full-shred fence commits on an expired subject, a new
    // retention hold MUST be rejected by BOTH PgPiiVaultStore AND PG 19 trigger BEFORE keyring revocation!
    let s_b4 = "pii_01J00000000000000000000215".to_owned();
    svc_a
        .create_subject(CreateSubjectInput {
            org_id: org_a.clone(),
            subject_id: s_b4.clone(),
            party_id: None,
            subject_category: SubjectCategory::Candidate,
            max_retention_basis: RetentionBasis::Candidate30d,
            effective_retain_until: Some(yesterday_iso.clone()),
            active_statutory_hold: false,
            litigation_hold: false,
            core_pii_json: Zeroizing::new(r#"{"fio":"Блокер Четыре"}"#.as_bytes().to_vec()),
            operational_pii_json: Zeroizing::new(br#"{"phone":"+79991112255"}"#.to_vec()),
            blind_index_fields: vec![],
            kek_version: 1,
            active_index_keys: vec![],
            created_at_ms: now_secs * 1000,
            creation_date_utc: yesterday_iso.clone(),
        })
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        svc_a
            .shred_subject_all_keys(
                &authz_a,
                &s_b4,
                DestructionReasonCode::RetentionExpired,
                default_signers(actor_a, None, &vk),
                "cmd_pg_b4_fence",
                Some(CrashBoundary::AfterFenceBeforeKeyring),
            )
            .await
            .is_err()
    );
    assert!(
        svc_a
            .register_hold(&RetentionHoldRecord {
                id: PrefixedUlid::generate("pii")
                    .map_err(|e| e.to_string())?
                    .to_string(),
                org_id: org_a.as_str().to_owned(),
                subject_id: s_b4.clone(),
                hold_basis: HoldBasis::TaxAuditArt8993Hold,
                hold_ref_id: "pg_late_hold_after_fence".to_owned(),
                retain_years_after_release: 5,
                opened_at: now_secs * 1000,
                released_at: None,
                released_by_actor_id: None,
            })
            .await
            .is_err(),
        "Blocker 4 PG 19: hold registration MUST fail after full-shred fence commits"
    );

    // Partial consent withdrawal on PG 19 -> creates WORM act, then verify security_invoker view,
    // slot-to-payload composite FK, and WORM UPDATE/DELETE/TRUNCATE guards on PG 19!
    let wd_pg = svc_a
        .withdraw_consent(
            &authz_a,
            &s_held,
            default_signers(actor_a, None, &vk),
            "cmd_pg_wd",
            None,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(wd_pg.subject.vault_status, VaultStatus::RestrictedLegalHold);
    let (_, pg_keys, _, _) = store_a
        .load_subject_state(org_a.as_str(), &s_held)
        .await
        .map_err(|e| e.to_string())?;
    let opt_key_id = pg_keys
        .iter()
        .find(|k| k.key_slot == aifina_org::pii_vault::KeySlot::OptOperationalDek)
        .ok_or("missing opt key")?
        .id
        .clone();
    verify_pg19_worm_view_and_slot_guards(
        &su,
        &rt,
        PgGuardCheckCtx {
            ten_id,
            org_a: org_a.as_str(),
            org_b: org_b.as_str(),
            actor_a,
            subject_id: &s_held,
            opt_key_id: &opt_key_id,
        },
    )
    .await?;

    Ok(())
}
