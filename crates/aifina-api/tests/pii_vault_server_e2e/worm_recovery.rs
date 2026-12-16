use super::*;

pub(super) async fn verify(fixture: &VaultFixture) -> Result<(), String> {
    let now_secs = fixture.now_secs;
    // --- INSTANCE 3: Ordinary restart 1 hour later (ZERO artificial future checkpointing!) ---
    let state3 = host::boot(fixture).await?;
    let ordinary_restart_boot_ms = (now_secs + 3600) * 1000;
    let verified_orgs = state3
        .verify_all_hosted_orgs_on_boot(Some(fixture.pod_id), ordinary_restart_boot_ms)
        .await
        .map_err(|p| {
            format!(
                "Blocker 6: ordinary restart 1h later MUST pass with intact pre-restart WORM history: {}",
                p.detail
            )
        })?;
    assert_eq!(verified_orgs, 1);

    // Blocker 6 fail-closed check: Truncated / stale external WORM history behind DB's committed
    // destruction timestamp MUST fail closed at boot admission!
    let intact_worm_bytes = std::fs::read(&fixture.worm_path).map_err(|e| e.to_string())?;
    let worm_sk = aifina_api::pii_vault_runtime::load_or_init_external_signing_key(
        &fixture.worm_key_path,
        false,
    )
    .map_err(|e| e.to_string())?;
    let stale_history = aifina_org::pii_vault::SignedWormActHistory::build_signed(
        (now_secs - 3600) * 1000,
        &[],
        &worm_sk,
    )
    .map_err(|e| e.to_string())?;
    stale_history
        .save_atomic_jcs(&fixture.worm_path)
        .map_err(|e| e.to_string())?;
    let boot_stale_err = state3
        .verify_all_hosted_orgs_on_boot(Some(fixture.pod_id), ordinary_restart_boot_ms)
        .await
        .err()
        .ok_or(
            "Blocker 6: verify_all_hosted_orgs_on_boot MUST fail closed when WORM history is stale/behind DB",
        )?;
    assert_eq!(boot_stale_err.code, "aifina.sys.fenced_reconciliation");

    // Restore intact external WORM history -> boot passes cleanly and scans BOTH committed acts!
    std::fs::write(&fixture.worm_path, &intact_worm_bytes).map_err(|e| e.to_string())?;
    let verified_after_restore = state3
        .verify_all_hosted_orgs_on_boot(Some(fixture.pod_id), ordinary_restart_boot_ms)
        .await
        .map_err(|p| {
            format!(
                "boot admission should pass after restoring intact WORM: {}",
                p.detail
            )
        })?;
    assert_eq!(verified_after_restore, 1);

    let boot_ctx = TenantCtx {
        tenant_id: fixture.ten_id.clone(),
        org_id: fixture.org_id.clone(),
        actor_id: fixture.acct_actor.clone(),
        actor_kind: ActorKind::Service,
        session_id: fixture.acct_ses.clone(),
        active_role_id: "sys.worker".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let rep = state3
        .pii_vault
        .verify_and_replay_worm_history_for_org(&boot_ctx, 0)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(rep.verified_acts_scanned, 2);
    assert_eq!(rep.already_applied_count, 2);

    // Blocker 6 live PG 19 crash-between-WORM-and-DB-commit proof:
    // Seed a 3rd expired subject, run destruction with `CrashBoundary::AfterWormBeforeDbCommit`
    // (external WORM fsyncs BEFORE Phase 4 PG DB commit!), verify PG DB is still uncommitted while
    // external WORM already holds the act, then run boot admission (`verify_all_hosted_orgs_on_boot`)
    // and prove boot replay completes the destruction on PostgreSQL 19 BEFORE traffic opens!
    let crash_pg_sid = "pii_01J00000000000000000000698".to_owned();
    let crash_yesterday = utc_date_from_epoch_secs(now_secs)
        .parse::<jiff::civil::Date>()
        .map_err(|e| e.to_string())?
        .checked_sub(1.day())
        .map_err(|e| e.to_string())?
        .to_string();
    state3
        .pii_vault
        .create_person_subject_for_ctx(
            &boot_ctx,
            Arc::clone(&state3.custody),
            crash_pg_sid.clone(),
            None,
            SubjectCategory::Candidate,
            RetentionBasis::Candidate30d,
            Some(crash_yesterday.clone()),
            false,
            false,
            Zeroizing::new(r#"{"fio":"Краш Ворм ПГ"}"#.as_bytes().to_vec()),
            Zeroizing::new(br#"{"phone":"+79997770098"}"#.to_vec()),
            vec![],
            now_secs * 1000,
            crash_yesterday,
        )
        .await
        .map_err(|e| e.to_string())?;
    let signer = state3
        .pii_vault
        .resolve_responsible_signer(fixture.admin_actor.as_str())
        .map_err(|e| e.to_string())?;
    let aifina_api::pii_vault_runtime::ResolvedPiiVaultStore::Pg(pg_store) = state3
        .pii_vault
        .store_for_ctx(&boot_ctx)
        .map_err(|e| e.to_string())?
    else {
        return Err("expected PG store".to_owned());
    };
    let crash_svc = state3
        .pii_vault
        .service_for_signer(
            pg_store,
            Arc::clone(&state3.custody),
            signer.signing_key.clone(),
        )
        .map_err(|e| e.to_string())?;
    let crash_authz = aifina_org::pii_vault::PiiVaultAuthzContext {
        org_id: fixture.org_id.clone(),
        actor_id: fixture.admin_actor.to_string(),
        actor_kind: ActorKind::Human,
        can_read_subject: true,
        can_read_statutory_archive: true,
        can_shred_subject: true,
        human_proof: Some(HumanActorProof {
            actor_user_id: fixture.admin_actor.clone(),
            session_id: fixture.admin_ses.clone(),
            proof_token: "mfa_pg_admin".to_owned(),
            issued_at_epoch_seconds: now_secs,
            max_age_seconds: 300,
        }),
        now_epoch_secs: now_secs,
    };
    let crash_res = aifina_store_pg::with_pg_custody_context(
        boot_ctx.clone(),
        false,
        crash_svc.shred_subject_all_keys(
            &crash_authz,
            &crash_pg_sid,
            aifina_org::pii_vault::DestructionReasonCode::RetentionExpired,
            vec![signer.to_rkn179_signer()],
            "cmd_pg_crash_after_worm",
            Some(aifina_org::pii_vault::CrashBoundary::AfterWormBeforeDbCommit),
        ),
    )
    .await;
    assert!(
        crash_res.is_err(),
        "injected crash after WORM fsync before PG commit must return error"
    );
    let status_before_boot: String = sqlx::query_scalar(
        "SELECT vault_status FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2",
    )
    .bind(fixture.org_id.as_str())
    .bind(&crash_pg_sid)
    .fetch_one(&fixture.su)
    .await
    .map_err(|e| e.to_string())?;
    assert_ne!(
        status_before_boot, "CRYPTO_SHREDDED",
        "PG DB must not yet be committed before boot replay"
    );
    // Boot admission replays the pre-commit WORM act onto PG BEFORE traffic opens!
    let verified_after_crash = state3
        .verify_all_hosted_orgs_on_boot(Some(fixture.pod_id), ordinary_restart_boot_ms)
        .await
        .map_err(|p| format!("boot replay after WORM crash failed: {}", p.detail))?;
    assert_eq!(verified_after_crash, 1);
    let status_after_boot: String = sqlx::query_scalar(
        "SELECT vault_status FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2",
    )
    .bind(fixture.org_id.as_str())
    .bind(&crash_pg_sid)
    .fetch_one(&fixture.su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        status_after_boot, "CRYPTO_SHREDDED",
        "Blocker 6: PG boot replay MUST finish pre-commit WORM destruction before traffic opens"
    );
    Ok(())
}
