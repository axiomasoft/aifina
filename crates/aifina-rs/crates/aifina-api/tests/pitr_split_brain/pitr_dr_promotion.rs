//! PITR restore at effect_seq=2 after 5 sends -> boot gate fences DB (0 sends,
//! JCS `423 aifina.sys.fenced_reconciliation`), `ClaimDisasterRecoveryWriterCommand`
//! reconciles receipts `3..=5` (`SENT_EXTERNAL_RECONCILED`, `RPO=0`, promotion `<= 30 s`),
//! and zombie PC A gets `409 WRITER_SUPERSEDED_BY_RECOVERY` on renewal AND dispatch.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use aifina_core::{ActorId, OrgId, SessionId, TenantCtx, TenantId, canonicalize_jcs_bytes};
use aifina_store_pg::{
    CpRuntimeAuthorityIssuer, DataPlanePoolFactory, EffectDispatchGateway,
    ExternalEffectSendRequest, PgStoreError, PoolFactoryConfig, PoolProfile,
    SignedReconciliationClearance, external_effect_idempotency_key, generate_lineage_uuid_v4,
};
use ed25519_dalek::{Signer as _, SigningKey};
use hyper::{Method, StatusCode};
use serde::Serialize;
use serde_json::json;

use super::fixtures::{
    MockExternalGateway, TestPg19, bootstrap_pg_authority, bootstrap_pg_second_pod_db, send_http,
    setup_http_with_authority,
};

#[tokio::test]
async fn pitr_restore_seq2_after_5_sends_zero_split_brain_and_409_superseded() -> Result<(), String>
{
    let pg = TestPg19::start("dr")?;
    let su = bootstrap_pg_authority(&pg).await?;

    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let mig_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_migrator", "aifina_mig_pw"),
        profile: PoolProfile::DirectMigrator,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let worker_pool =
        DataPlanePoolFactory::connect_worker(&pg.dsn("aifina_worker", "aifina_wrk_pw"), 4, 5_000)
            .await
            .map_err(|e| e.to_string())?;

    let ten = TenantId::parse("ten_01J00000000000000000000901").map_err(|e| e.to_string())?;
    let org = OrgId::parse("org_01J00000000000000000000901").map_err(|e| e.to_string())?;
    let act = ActorId::parse("usr_01J00000000000000000000901").map_err(|e| e.to_string())?;
    let ses = SessionId::generate();

    sqlx::query("INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) VALUES ($1, $2, 'T', 'PRO') ON CONFLICT (id) DO NOTHING")
        .bind(ten.as_str()).bind(act.as_str()).execute(&cp_pool).await.map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status)
         VALUES ('pod_1', 'DEDICATED_DB', '127.0.0.1:6432', '127.0.0.1:6433', 'pg', 10, 'ONLINE_ACCEPTING'),
                ('pod_2', 'DEDICATED_DB', '127.0.0.1:6432', '127.0.0.1:6433', 'pg2', 10, 'ONLINE_ACCEPTING')
         ON CONFLICT (pod_id) DO NOTHING",
    ).execute(&cp_pool).await.map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, 'pod_1', 'db1', 1, 1, 1, 'ACTIVE') ON CONFLICT (org_id) DO NOTHING",
    ).bind(org.as_str()).bind(ten.as_str()).execute(&cp_pool).await.map_err(|e| e.to_string())?;
    let origin_lin = generate_lineage_uuid_v4().map_err(|e| e.to_string())?;
    let active_lin_a = origin_lin.clone();
    {
        let mut tx = su.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
             VALUES ($1, 1000, 'PITR Org', 'ZZ', 'USD', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')",
        ).bind(org.as_str()).bind(ten.as_str()).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("INSERT INTO public.sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, updated_at) VALUES ($1, 1, FALSE, FALSE, 1000)")
            .bind(org.as_str()).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.sys_runtime_lineage (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
             VALUES ($1, $2, $3, 1, 0, '0', FALSE, 'CLEAN', 1000)",
        ).bind(org.as_str()).bind(&origin_lin).bind(&active_lin_a).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let issuer_sk = SigningKey::from_bytes(&[0x31u8; 32]);
    let owner_sk = SigningKey::from_bytes(&[0x41u8; 32]);
    let mut trusted = BTreeMap::new();
    trusted.insert("kid_1".to_owned(), issuer_sk.verifying_key());
    let issuer = CpRuntimeAuthorityIssuer::new(
        cp_pool.clone(),
        "kid_1",
        SigningKey::from_bytes(&issuer_sk.to_bytes()),
        trusted.clone(),
    );
    issuer
        .register_org_ledger(org.as_str(), "pod_1", 1, &origin_lin, &active_lin_a, "1000")
        .await
        .map_err(|e| e.to_string())?;

    let now_ms = jiff::Timestamp::now().as_millisecond();
    let gw = Arc::new(MockExternalGateway::default());
    let ctx = TenantCtx {
        tenant_id: ten.clone(),
        org_id: org.clone(),
        actor_id: act.clone(),
        actor_kind: aifina_core::ActorKind::Human,
        session_id: ses.clone(),
        active_role_id: "builtin.owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    };

    // 1. Primary sends 5 external effects (seq 1..=5) cleanly before outage!
    let token_a = issuer
        .issue_token(org.as_str(), "pod_1", now_ms - 1000, 120_000)
        .await
        .map_err(|e| e.to_string())?;
    for seq in 1..=5i64 {
        let req = ExternalEffectSendRequest {
            org_id: org.as_str().to_owned(),
            cmd_id: format!("cmd_01J0000000000000000000000{seq}"),
            effect_seq: seq,
            gateway_kind: "BANK".to_owned(),
            payload_jcs: json!({ "seq": seq.to_string() }).to_string(),
        };
        let res = EffectDispatchGateway::dispatch_effect(
            &rw_pool,
            &ctx,
            &issuer,
            &token_a,
            &trusted,
            gw.as_ref(),
            &req,
            now_ms,
        )
        .await
        .map_err(|e| format!("send {seq}: {e}"))?;
        assert_eq!(res.state, "SENT");
        sqlx::query(
            "UPDATE public.sys_runtime_lineage SET last_external_effect_seq = $2 WHERE org_id = $1",
        )
        .bind(org.as_str())
        .bind(seq)
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    }
    assert_eq!(gw.sent_keys.lock().map_err(|_| "lock")?.len(), 5);

    // 2. Mandatory pre-PITR Cloud authority bump BEFORE DB restore!
    let bumped = issuer
        .bump_writer_epoch_for_pitr(org.as_str(), 1)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(bumped, 2);

    // Simulate PITR restore back to seq = 2 (`last_external_effect_seq = 2`, while intents 3..=5 were DISPATCHING at seq=2 snapshot):
    {
        let mut tx = su.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.sys_runtime_lineage SET db_writer_epoch = 1, last_external_effect_seq = 2 WHERE org_id = $1")
            .bind(org.as_str()).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "UPDATE public.sys_external_effect_intent SET state = 'DISPATCHING', external_receipt_ref = NULL
             WHERE org_id = $1 AND effect_seq >= 3",
        ).bind(org.as_str()).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let (state, addr, bearer, proof_tok, stop_tok, srv_h) = setup_http_with_authority(
        cp_pool.clone(),
        rw_pool.clone(),
        mig_pool.clone(),
        ten.clone(),
        org.clone(),
        act.clone(),
        ses.clone(),
        Arc::clone(&gw),
        owner_sk.verifying_key(),
        &issuer_sk,
    )
    .await?;

    // Blocker 5 regression: ApiState WITHOUT any configured anchor MUST fail closed on boot admission!
    let unconfigured_state = aifina_api::ApiState::new(
        aifina_api::ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let no_anchor_err = unconfigured_state
        .verify_authority_boot_admission(&ctx, 1, None, now_ms)
        .await;
    assert!(
        matches!(no_anchor_err, Err(ref p) if p.code == "aifina.sys.fenced_reconciliation"),
        "boot admission WITHOUT external anchor MUST fail closed (Blocker 5): {no_anchor_err:?}"
    );

    // 3. Boot admission gate detects PITR rollback -> fences DB with ZERO new connector sends!
    let boot_err = state
        .verify_authority_boot_admission(&ctx, 1, None, now_ms)
        .await;
    assert!(matches!(boot_err, Err(ref p) if p.code == "aifina.sys.fenced_reconciliation"));
    assert_eq!(
        gw.sent_keys.lock().map_err(|_| "lock")?.len(),
        5,
        "boot fence MUST allow ZERO additional sends"
    );

    // Blocker 6 regression: ordinary DB roles (`aifina_runtime` AND `aifina_worker`) MUST NOT be
    // able to clear quarantine via direct UPDATE, promote_runtime_lineage_dr, or quarantine helper!
    for (role_label, pool_ref) in [
        ("aifina_runtime", &rw_pool),
        ("aifina_worker", worker_pool.pool()),
    ] {
        let mut rtx = aifina_store_pg::TenantTx::begin(
            pool_ref,
            aifina_store_pg::TenantTxPrologue::write(
                aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)
                    .map_err(|e| e.to_string())?,
            ),
        )
        .await
        .map_err(|e| e.to_string())?;
        let direct_upd = sqlx::query(
            "UPDATE public.sys_runtime_lineage SET fenced_read_only = FALSE, reconciliation_status = 'CLEAN' WHERE org_id = $1",
        )
        .bind(org.as_str())
        .execute(rtx.conn())
        .await;
        assert!(
            direct_upd.is_err(),
            "{role_label} MUST NOT have UPDATE privilege on sys_runtime_lineage (Blocker 6)"
        );
        let _ = rtx.rollback().await;

        let mut rtx2 = aifina_store_pg::TenantTx::begin(
            pool_ref,
            aifina_store_pg::TenantTxPrologue::write(
                aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)
                    .map_err(|e| e.to_string())?,
            ),
        )
        .await
        .map_err(|e| e.to_string())?;
        let priv_fn = sqlx::query(
            "SELECT axioma.promote_runtime_lineage_dr($1, $2, 99, 5, '{}', repeat('a', 128), $3)",
        )
        .bind(org.as_str())
        .bind(&origin_lin)
        .bind(now_ms)
        .execute(rtx2.conn())
        .await;
        assert!(
            priv_fn.is_err(),
            "{role_label} MUST NOT be allowed to execute promote_runtime_lineage_dr (Blocker 6)"
        );
        let _ = rtx2.rollback().await;

        let mut rtx3 = aifina_store_pg::TenantTx::begin(
            pool_ref,
            aifina_store_pg::TenantTxPrologue::write(
                aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)
                    .map_err(|e| e.to_string())?,
            ),
        )
        .await
        .map_err(|e| e.to_string())?;
        let clean_q = sqlx::query("SELECT axioma.quarantine_runtime_lineage($1, 'CLEAN', $2)")
            .bind(org.as_str())
            .bind(now_ms)
            .execute(rtx3.conn())
            .await;
        assert!(
            clean_q.is_err(),
            "{role_label} MUST NOT be able to pass 'CLEAN' to quarantine_runtime_lineage (Blocker 6)"
        );
        let _ = rtx3.rollback().await;
    }

    // Ordinary HTTP mutation MUST return JCS 423 `aifina.sys.fenced_reconciliation`, while GET succeeds!
    let (st_423, body_423) = send_http(
        addr,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &bearer,
        &[("Idempotency-Key", "idem-while-fenced-1")],
        Some(json!({ "id": "dir_01J00000000000000000000001", "name": "Recovered writer" })),
    )
    .await?;
    assert_eq!(st_423, StatusCode::LOCKED);
    assert_eq!(
        body_423.get("code").and_then(|v| v.as_str()),
        Some("aifina.sys.fenced_reconciliation")
    );
    let (st_get, _) =
        send_http(addr, Method::GET, "/api/v1/org/current", &bearer, &[], None).await?;
    assert_eq!(st_get, StatusCode::OK);

    // 4. Execute `ClaimDisasterRecoveryWriterCommand` via HTTP with HumanActorProof + owner recovery key + SignedClearance!
    let dr_start = Instant::now();
    let new_lin = generate_lineage_uuid_v4().map_err(|e| e.to_string())?;
    let nonce = "dr-nonce-001";
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ClaimSig<'a> {
        org_id: &'a str,
        origin_lineage_id: &'a str,
        proposed_active_lineage_id: &'a str,
        recovery_nonce: &'a str,
    }
    let jcs_sig = canonicalize_jcs_bytes(&ClaimSig {
        org_id: org.as_str(),
        origin_lineage_id: &origin_lin,
        proposed_active_lineage_id: &new_lin,
        recovery_nonce: nonce,
    })
    .map_err(|e| e.to_string())?;
    let owner_sig = hex::encode(owner_sk.sign(&jcs_sig).to_bytes());
    let clearance = SignedReconciliationClearance::sign(
        org.as_str().to_owned(),
        new_lin.clone(),
        5,
        act.as_str().to_owned(),
        now_ms,
        &owner_sk,
    )?;
    // Send strictly Boundary-Free JSON body (orgId/humanProof derived server-side from PipelineRequestContext):
    let dr_body = json!({
        "proposedActiveLineageId": new_lin,
        "recoveryNonce": nonce,
        "ownerRecoverySignatureHex": owner_sig,
        "signedClearance": {
            "promotedLineageId": clearance.promoted_lineage_id,
            "reconciledEffectSeq": clearance.reconciled_effect_seq,
            "issuedAtMs": clearance.issued_at_ms,
            "signatureEd25519Hex": clearance.signature_ed25519_hex,
        }
    });

    let (st_dr, body_dr) = send_http(
        addr,
        Method::POST,
        "/api/v1/authority/claim-dr-writer",
        &bearer,
        &[("X-Human-Actor-Proof", &proof_tok)],
        Some(dr_body),
    )
    .await?;
    assert_eq!(st_dr, StatusCode::OK, "DR claim failed: {body_dr}");
    assert!(
        dr_start.elapsed().as_secs_f64() <= 30.0,
        "DR promotion exceeded 30s"
    );
    assert_eq!(
        body_dr.get("originLineageId").and_then(|v| v.as_str()),
        Some(origin_lin.as_str())
    );
    assert_eq!(
        body_dr.get("reconciledCount").and_then(|v| v.as_u64()),
        Some(3)
    );

    // Confirm intents 3..=5 became SENT_EXTERNAL_RECONCILED with RPO=0 and ZERO duplicate sends!
    let reconciled: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.sys_external_effect_intent WHERE org_id = $1 AND effect_seq BETWEEN 3 AND 5 AND state = 'SENT_EXTERNAL_RECONCILED'",
    ).bind(org.as_str()).fetch_one(&su).await.map_err(|e| e.to_string())?;
    assert_eq!(reconciled, 3);
    assert_eq!(gw.sent_keys.lock().map_err(|_| "lock")?.len(), 5);

    // Post-DR ordinary mutation now succeeds (`201`), AND zombie PC A with UNEXPIRED `token_a` gets 409 WRITER_SUPERSEDED_BY_RECOVERY on renewal AND dispatch!
    let (st_ok, body_ok) = send_http(
        addr,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &bearer,
        &[("Idempotency-Key", "idem-after-dr-recovery-1")],
        Some(json!({ "id": "dir_01J00000000000000000000001", "name": "Recovered writer" })),
    )
    .await?;
    assert!(
        st_ok.is_success(),
        "post-DR mutation failed: {st_ok} {body_ok}"
    );

    let renew_err = issuer
        .renew_token(
            org.as_str(),
            "pod_1",
            &active_lin_a,
            1,
            now_ms + 500,
            60_000,
        )
        .await;
    assert!(
        matches!(renew_err, Err(PgStoreError::WriterSuperseded(_))),
        "zombie renewal MUST fail with 409 WRITER_SUPERSEDED_BY_RECOVERY: {renew_err:?}"
    );

    let zombie_req = ExternalEffectSendRequest {
        org_id: org.as_str().to_owned(),
        cmd_id: "cmd_01J00000000000000000000099".to_owned(),
        effect_seq: 6,
        gateway_kind: "BANK".to_owned(),
        payload_jcs: "{}".to_owned(),
    };
    let disp_err = EffectDispatchGateway::dispatch_effect(
        &rw_pool,
        &ctx,
        &issuer,
        &token_a,
        &trusted,
        gw.as_ref(),
        &zombie_req,
        now_ms + 500,
    )
    .await;
    assert!(
        matches!(disp_err, Err(PgStoreError::WriterSuperseded(_))),
        "zombie dispatch with unexpired token MUST fail with 409 WRITER_SUPERSEDED_BY_RECOVERY"
    );
    assert_ne!(
        external_effect_idempotency_key(&origin_lin, org.as_str(), "a"),
        external_effect_idempotency_key(&origin_lin, org.as_str(), "b")
    );

    // 5. B5 Round-3 regression: org ALREADY passed boot verification on `pod_1` (epoch 1).
    //    Now move placement to `pod_2` (epoch 2), where `pod_2` is an unchecked restored DB
    //    locally claiming `reconciliation_status = 'CLEAN', fenced_read_only = FALSE` with stale
    //    lineage/writer_epoch. Cached verification for `(org, pod_1, 1)` MUST NOT carry over to
    //    `(org, pod_2, 2)` — HTTP mutation MUST trigger fresh external-anchor verification, return
    //    `423 LOCKED` (`aifina.sys.fenced_reconciliation`), quarantine `pod_2`, and commit ZERO writes!
    assert!(
        state.is_org_boot_verified(org.as_str(), "pod_1", 1),
        "pod_1 at epoch 1 must be cached as boot-verified after DR promotion"
    );
    assert!(
        !state.is_org_boot_verified(org.as_str(), "pod_2", 2),
        "B5: pod_2 at epoch 2 MUST NOT inherit pod_1 boot verification"
    );

    let su_pod2 = bootstrap_pg_second_pod_db(&pg, &su, "aifina_pitr_pod2").await?;
    {
        let mut tx = su_pod2.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
             VALUES ($1, 1000, 'PITR Org Restored Pod2', 'ZZ', 'USD', 'LEGAL_ENTITY', $2, 2, 'ACTIVE', '{}')",
        )
        .bind(org.as_str())
        .bind(ten.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, updated_at)
             VALUES ($1, 2, FALSE, FALSE, 1000)",
        )
        .bind(org.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        // Restored DB locally reports `CLEAN` + `fenced_read_only = FALSE`, but has STALE lineage & epoch 1!
        sqlx::query(
            "INSERT INTO public.sys_runtime_lineage
             (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
             VALUES ($1, $2, $3, 1, 2, '0', FALSE, 'CLEAN', 1000)",
        )
        .bind(org.as_str())
        .bind(&origin_lin)
        .bind(&active_lin_a)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let rw_pod2 = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn_for_db("aifina_pitr_pod2", "aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    if let Some(ref router) = state.placement_router {
        router.register_pod_pools("pod_2", rw_pod2.clone(), rw_pod2);
    }

    // Fence pod_1 and move CP placement from pod_1 (epoch 1) -> pod_2 (epoch 2) WITHOUT clearing L1 cache first!
    {
        let mut tx = su.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.core_organization SET write_fence_state = 'MOVED_READ_ONLY' WHERE id = $1")
            .bind(org.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.sys_org_local_epoch SET write_fenced = TRUE WHERE org_id = $1")
            .bind(org.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }
    let moved_ep: i64 = sqlx::query_scalar(
        "SELECT aifina_cp.cp_cas_placement($1, 1, 'pod_2', 'aifina_pitr_pod2', 'ACTIVE')",
    )
    .bind(org.as_str())
    .fetch_one(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(moved_ep, 2);

    // Send ordinary HTTP mutation: MUST NOT trust pod_1's cached verification for pod_2!
    let (st_pod2_423, body_pod2_423) = send_http(
        addr,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &bearer,
        &[("Idempotency-Key", "idem-unchecked-pod2-must-fail-1")],
        Some(json!({ "id": "dir_01J00000000000000000000001", "name": "Recovered writer" })),
    )
    .await?;
    assert_eq!(
        st_pod2_423,
        StatusCode::LOCKED,
        "B5: moving from verified pod_1 to unchecked restored pod_2 MUST return 423 LOCKED, got {st_pod2_423}: {body_pod2_423}"
    );
    assert_eq!(
        body_pod2_423.get("code").and_then(|v| v.as_str()),
        Some("aifina.sys.fenced_reconciliation")
    );

    // Verify ZERO receipts were written to pod_2 AND pod_2 was quarantined in sys_runtime_lineage!
    let pod2_receipts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.cmd_receipt WHERE org_id = $1")
            .bind(org.as_str())
            .fetch_one(&su_pod2)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        pod2_receipts, 0,
        "B5: ZERO writes may commit on unchecked restored pod_2"
    );
    let (pod2_fenced, pod2_status): (bool, String) = sqlx::query_as(
        "SELECT fenced_read_only, reconciliation_status FROM public.sys_runtime_lineage WHERE org_id = $1",
    )
    .bind(org.as_str())
    .fetch_one(&su_pod2)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        pod2_fenced && pod2_status != "CLEAN",
        "B5: fresh external-anchor boot check MUST quarantine unchecked restored pod_2 (got fenced={pod2_fenced}, status={pod2_status})"
    );

    stop_tok.cancel();
    let _ = srv_h.await;
    Ok(())
}
