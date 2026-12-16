//! Tests `RuntimeAuthorityTokenV1` bounds (`TTL <= 180s`, `kid`, JCS), On-Prem `ServerSealFileAnchor`
//! atomic fsync+rename+torn vault detection, Desktop Keychain `aifina.lineage.<lineage_id>`
//! clone fence & recovery, and `EffectDispatchGateway` ambiguous-send receipt quarantine.

#[path = "anchors_and_dispatch/desktop_recovery.rs"]
mod desktop_recovery;
#[path = "anchors_and_dispatch/token_bounds.rs"]
mod token_bounds;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::{HumanActorProof, OsSecretStorePort};
use aifina_schema_gen::{baseline_table_specs, compile_all_sqlite_migration};
use aifina_store_pg::{
    CpRuntimeAuthorityIssuer, DataPlanePoolFactory, EffectDispatchGateway,
    ExternalEffectSendRequest, OnPremSealAnchorAdapter, PgStoreError, PoolFactoryConfig,
    PoolProfile, RuntimeAuthorityGuard, RuntimeAuthorityTokenPayloadV1, RuntimeAuthorityTokenV1,
    ServerSealFileAnchor, generate_lineage_uuid_v4,
};
use aifina_store_sqlite::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL;
use aifina_store_sqlite::authority_keychain::{
    SqliteSignedReconciliationClearance, claim_disaster_recovery_writer_sqlite,
    desktop_external_effect_idempotency_key,
};
use aifina_store_sqlite::local_authority_anchor::{
    AuthoritySealPayload, InstanceWriteMode, LocalAuthorityAnchor, LocalDbAuthorityState,
};
use aifina_store_sqlite::os_secret_store::InMemoryOsSecretStore;
use ed25519_dalek::{Signer as _, SigningKey};
use serde::Serialize;

use super::fixtures::{MockExternalGateway, authority_database};

#[tokio::test]
async fn external_anchors_token_bounds_desktop_keychain_and_ambiguous_dispatch()
-> Result<(), String> {
    let (pg, su) = authority_database("pitr_anchors", true).await?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ten = TenantId::parse("ten_01J00000000000000000000951").map_err(|e| e.to_string())?;
    let org = OrgId::parse("org_01J00000000000000000000951").map_err(|e| e.to_string())?;
    let act = ActorId::parse("usr_01J00000000000000000000951").map_err(|e| e.to_string())?;

    // 1. RuntimeAuthorityTokenV1 TTL <= 180s, issued <= now < expires, kid validation
    let token_sk = SigningKey::from_bytes(&[0x19u8; 32]);
    let mut keys = BTreeMap::new();
    keys.insert("kid_main".to_owned(), token_sk.verifying_key());
    let now_ms = 1_700_000_000_000i64;
    token_bounds::assert_token_bounds(&org, &token_sk, now_ms, &keys).await?;

    // 2. On-Prem ServerSealFileAnchor: outside pg_data_dir check + vault parity + torn corruption detection
    let tmp_dir = std::env::temp_dir().join(format!("aifina-onprem-seal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    let pg_data_dir = tmp_dir.join("pgdata");
    let seal_path = tmp_dir.join("vault").join("seal.jcs");
    let vault = Arc::new(InMemoryOsSecretStore::new());
    let lin1 = generate_lineage_uuid_v4().map_err(|e| e.to_string())?;

    assert!(
        ServerSealFileAnchor::initialize_new(
            org.as_str(),
            pg_data_dir.join("seal.jcs"),
            &pg_data_dir,
            Arc::clone(&vault) as Arc<dyn OsSecretStorePort>,
            AuthoritySealPayload {
                origin_lineage_id: lin1.clone(),
                active_lineage_id: lin1.clone(),
                expected_writer_epoch: 1,
                high_water_effect_seq: 0,
                high_water_doc_numbers: BTreeMap::new(),
            },
            &token_sk,
        )
        .is_err(),
        "seal inside pg_data_dir MUST be forbidden"
    );

    let seal_anchor = ServerSealFileAnchor::initialize_new(
        org.as_str(),
        seal_path.clone(),
        &pg_data_dir,
        Arc::clone(&vault) as Arc<dyn OsSecretStorePort>,
        AuthoritySealPayload {
            origin_lineage_id: lin1.clone(),
            active_lineage_id: lin1.clone(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: BTreeMap::new(),
        },
        &token_sk,
    )
    .map_err(|e| e.to_string())?;
    let _adapter =
        OnPremSealAnchorAdapter::new(seal_anchor, SigningKey::from_bytes(&token_sk.to_bytes()));

    // Corrupt vault entry -> load_and_verify fences FencedReconciliationMode
    let _ = vault.put_kek(
        &ServerSealFileAnchor::vault_key(org.as_str()),
        &zeroize::Zeroizing::new([0xFFu8; 32]),
    );
    let torn = ServerSealFileAnchor::load_and_verify(
        org.as_str(),
        seal_path.clone(),
        &pg_data_dir,
        Arc::clone(&vault) as Arc<dyn OsSecretStorePort>,
        token_sk.verifying_key(),
        &lin1,
        1,
        0,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(
        torn.mode(),
        InstanceWriteMode::FencedReconciliationMode,
        "torn vault vs seal MUST fence writes"
    );

    desktop_recovery::verify_clone_recovery(&org, &act, &token_sk, &lin1, &tmp_dir).await?;

    // 4. Ambiguous EffectDispatchGateway send -> unresolved quarantined (`QUARANTINED_AMBIGUOUS`) vs confirmed (`SENT_EXTERNAL_RECONCILED`)
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) VALUES ($1, $2, 'T2', 'PRO') ON CONFLICT (id) DO NOTHING")
        .bind(ten.as_str()).bind(act.as_str()).execute(&cp_pool).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status) VALUES ('pod_1', 'DEDICATED_DB', '127.0.0.1:6432', '127.0.0.1:6433', 'pg', 10, 'ONLINE_ACCEPTING') ON CONFLICT (pod_id) DO NOTHING")
        .execute(&cp_pool).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state) VALUES ($1, $2, 'pod_1', 'db1', 1, 1, 1, 'ACTIVE') ON CONFLICT (org_id) DO NOTHING")
        .bind(org.as_str()).bind(ten.as_str()).execute(&cp_pool).await.map_err(|e| e.to_string())?;
    {
        let mut tx = su.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("INSERT INTO public.core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) VALUES ($1, 1000, 'Amb Org', 'ZZ', 'USD', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')")
            .bind(org.as_str()).bind(ten.as_str()).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("INSERT INTO public.sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, updated_at) VALUES ($1, 1, FALSE, FALSE, 1000)")
            .bind(org.as_str()).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("INSERT INTO public.sys_runtime_lineage (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at) VALUES ($1, $2, $2, 1, 0, '0', FALSE, 'CLEAN', 1000)")
            .bind(org.as_str()).bind(&lin1).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let issuer = CpRuntimeAuthorityIssuer::new(
        cp_pool,
        "kid_main",
        SigningKey::from_bytes(&token_sk.to_bytes()),
        keys.clone(),
    );
    issuer
        .register_org_ledger(org.as_str(), "pod_1", 1, &lin1, &lin1, "1000")
        .await
        .map_err(|e| e.to_string())?;
    let live_ms = jiff::Timestamp::now().as_millisecond();
    let tok_live = issuer
        .issue_token(org.as_str(), "pod_1", live_ms - 1000, 120_000)
        .await
        .map_err(|e| e.to_string())?;
    let ctx = TenantCtx {
        tenant_id: ten,
        org_id: org.clone(),
        actor_id: act,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "builtin.owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };

    let gw = MockExternalGateway::default();
    gw.next_ambiguous.store(true, Ordering::SeqCst);
    gw.ambiguous_has_receipt.store(false, Ordering::SeqCst);
    let amb_req = ExternalEffectSendRequest {
        org_id: org.as_str().to_owned(),
        cmd_id: "cmd_01J00000000000000000000501".to_owned(),
        effect_seq: 1,
        gateway_kind: "EDO".to_owned(),
        payload_jcs: "{}".to_owned(),
    };
    let q_out = EffectDispatchGateway::dispatch_effect(
        &rw_pool, &ctx, &issuer, &tok_live, &keys, &gw, &amb_req, live_ms,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(q_out.state, "QUARANTINED_AMBIGUOUS");
    assert_eq!(gw.sent_keys.lock().map_err(|_| "lock")?.len(), 1);

    // Blocker 7 regression: retrying a QUARANTINED_AMBIGUOUS effect without a receipt MUST fail
    // closed and MUST NOT invoke gateway.send_effect again (still 1 send total!).
    let retry_amb = EffectDispatchGateway::dispatch_effect(
        &rw_pool,
        &ctx,
        &issuer,
        &tok_live,
        &keys,
        &gw,
        &amb_req,
        live_ms + 100,
    )
    .await;
    assert!(
        matches!(retry_amb, Err(PgStoreError::AuthorityFenced(_))),
        "retrying QUARANTINED_AMBIGUOUS without receipt MUST fail closed: {retry_amb:?}"
    );
    assert_eq!(
        gw.sent_keys.lock().map_err(|_| "lock")?.len(),
        1,
        "blind resend of QUARANTINED_AMBIGUOUS is strictly forbidden"
    );

    // When the gateway later confirms the receipt via query_receipt, retry reconciles to
    // SENT_EXTERNAL_RECONCILED WITHOUT calling send_effect again (still 1 send total!).
    gw.receipts
        .lock()
        .map_err(|_| "lock")?
        .insert(q_out.idempotency_key.clone(), "rcpt_later_found".to_owned());
    let reconciled_out = EffectDispatchGateway::dispatch_effect(
        &rw_pool,
        &ctx,
        &issuer,
        &tok_live,
        &keys,
        &gw,
        &amb_req,
        live_ms + 200,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(reconciled_out.state, "SENT_EXTERNAL_RECONCILED");
    assert_eq!(
        reconciled_out.external_receipt_ref.as_deref(),
        Some("rcpt_later_found")
    );
    assert_eq!(
        gw.sent_keys.lock().map_err(|_| "lock")?.len(),
        1,
        "reconciling ambiguous intent via query_receipt MUST NOT trigger a second send"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
    let _ = PgStoreError::Backend(String::new());
    let _ = RuntimeAuthorityGuard::load_db_lineage;
    Ok(())
}
