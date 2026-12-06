//! Tests `RuntimeAuthorityTokenV1` bounds (`TTL <= 180s`, `kid`, JCS), On-Prem `ServerSealFileAnchor`
//! atomic fsync+rename+torn vault detection, Desktop Keychain `aifina.lineage.<lineage_id>`
//! clone fence & recovery, and `EffectDispatchGateway` ambiguous-send receipt quarantine.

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

use super::fixtures::{MockExternalGateway, TestPg19, bootstrap_pg_authority};

#[tokio::test]
async fn external_anchors_token_bounds_desktop_keychain_and_ambiguous_dispatch()
-> Result<(), String> {
    let pg = TestPg19::start("anc")?;
    let su = bootstrap_pg_authority(&pg).await?;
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
    let bad_ttl = RuntimeAuthorityTokenPayloadV1 {
        version: aifina_store_pg::authority::RUNTIME_AUTHORITY_VERSION.to_owned(),
        kid: "kid_main".to_owned(),
        org_id: org.as_str().to_owned(),
        pod_id: "pod_1".to_owned(),
        placement_epoch: "1".to_owned(),
        origin_lineage_id: "lin_orig".to_owned(),
        lineage_id: "lin_orig".to_owned(),
        expected_writer_epoch: "1".to_owned(),
        high_water_effect_seq: "0".to_owned(),
        issued_at_utc_ms: now_ms.to_string(),
        expires_at_utc_ms: (now_ms + 181_000).to_string(),
    };
    assert!(
        RuntimeAuthorityTokenV1::sign(bad_ttl.clone(), &token_sk).is_err(),
        "TTL > 180s MUST be rejected"
    );

    let mut good_pl = bad_ttl;
    good_pl.expires_at_utc_ms = (now_ms + 120_000).to_string();
    let tok = RuntimeAuthorityTokenV1::sign(good_pl, &token_sk)?;
    assert!(tok.verify(&keys, now_ms).is_ok());
    assert!(
        tok.verify(&keys, now_ms - 1).is_err(),
        "issued > now MUST fail"
    );
    assert!(
        tok.verify(&keys, now_ms + 120_000).is_err(),
        "now >= expires MUST fail"
    );
    assert!(
        tok.verify(&BTreeMap::new(), now_ms).is_err(),
        "untrusted kid MUST fail"
    );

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

    // 3. Desktop OS Keychain `aifina.lineage.<lineage_id>` clone fence + DR recovery
    let desk_dir = tmp_dir.join("desktop_db");
    std::fs::create_dir_all(&desk_dir).map_err(|e| e.to_string())?;
    let desk_sqlite = desk_dir.join("desk.sqlite");
    let conn = rusqlite::Connection::open(&desk_sqlite).map_err(|e| e.to_string())?;
    conn.execute_batch(
        &compile_all_sqlite_migration(&baseline_table_specs()).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO sys_runtime_lineage (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
         VALUES (?1, ?2, ?2, 1, 0, '0', 0, 'CLEAN', 1000)",
        rusqlite::params![org.as_str(), &lin1],
    ).map_err(|e| e.to_string())?;

    let d_seal = tmp_dir.join("desktop_seal").join("seal.jcs");
    let desk_vault = InMemoryOsSecretStore::new();
    let mut anc_ok = LocalAuthorityAnchor::initialize_new_with_keychain(
        d_seal.clone(),
        &desk_dir,
        AuthoritySealPayload {
            origin_lineage_id: lin1.clone(),
            active_lineage_id: lin1.clone(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: BTreeMap::new(),
        },
        &token_sk,
        &desk_vault,
    )
    .map_err(|e| e.to_string())?;
    anc_ok
        .record_commit_high_water_with_keychain(1, &BTreeMap::new(), &token_sk, &desk_vault)
        .map_err(|e| e.to_string())?;

    // Copy DB onto another host with EMPTY keychain -> clone detected & fenced ClonedInstanceReadOnly!
    let cloned_vault = InMemoryOsSecretStore::new();
    let mut cloned_anc = LocalAuthorityAnchor::load_and_verify_with_keychain(
        d_seal,
        &desk_dir,
        token_sk.verifying_key(),
        &LocalDbAuthorityState {
            lineage_id: lin1.clone(),
            writer_epoch: 1,
            effect_seq: 1,
            doc_numbers: BTreeMap::new(),
        },
        &cloned_vault,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(cloned_anc.mode(), InstanceWriteMode::ClonedInstanceReadOnly);

    // Seed a pending DISPATCHING intent on Desktop SQLite to prove Blocker 9 receipt reconciliation + clearance!
    conn.execute(
        "INSERT INTO sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at)
         VALUES (?1, 1, 0, 0, 1, 1000)",
        rusqlite::params![org.as_str()],
    )
    .map_err(|e| e.to_string())?;
    let desk_cmd_id = "cmd_01J00000000000000000000777";
    let desk_idem = desktop_external_effect_idempotency_key(&lin1, org.as_str(), desk_cmd_id);
    conn.execute(
        "INSERT INTO sys_external_effect_intent
         (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
         VALUES (?1, ?2, ?3, 2, 1, 1, 'BANK', '{}', 'DISPATCHING', 1000)",
        rusqlite::params![org.as_str(), desk_cmd_id, &desk_idem],
    )
    .map_err(|e| e.to_string())?;

    // Promote cloned Desktop node via claim_disaster_recovery_writer_sqlite:
    // First WITHOUT clearance -> MUST fail closed and leave DB in FENCED_RECONCILIATION_MODE (Blocker 9!)
    let lin2 = generate_lineage_uuid_v4().map_err(|e| e.to_string())?;
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct RecSig<'a> {
        org_id: &'a str,
        origin_lineage_id: &'a str,
        proposed_active_lineage_id: &'a str,
        reconciled_effect_seq: String,
        recovery_nonce: &'a str,
    }
    let rsig_bytes = aifina_core::canonicalize_jcs_bytes(&RecSig {
        org_id: org.as_str(),
        origin_lineage_id: &lin1,
        proposed_active_lineage_id: &lin2,
        reconciled_effect_seq: "2".to_owned(),
        recovery_nonce: "d-nonce",
    })
    .map_err(|e| e.to_string())?;
    let desk_sig_hex = hex::encode(token_sk.sign(&rsig_bytes).to_bytes());
    let desk_hap = HumanActorProof {
        actor_user_id: act.clone(),
        session_id: SessionId::generate(),
        proof_token: "hap_desk".to_owned(),
        issued_at_epoch_seconds: 100,
        max_age_seconds: 300,
    };
    let expected_idem_c = desk_idem.clone();
    let no_clr_err = claim_disaster_recovery_writer_sqlite(
        &conn,
        &mut cloned_anc,
        &cloned_vault,
        org.as_str(),
        lin2.clone(),
        &BTreeMap::new(),
        2,
        &desk_hap,
        "d-nonce",
        &desk_sig_hex,
        &token_sk.verifying_key(),
        None,
        move |k| {
            if k == expected_idem_c {
                Ok(Some("desk_rcpt_2".to_owned()))
            } else {
                Ok(None)
            }
        },
        &token_sk,
        200_000,
    );
    assert!(
        no_clr_err.is_err(),
        "Desktop DR without SignedReconciliationClearance MUST fail closed"
    );
    let desk_status_after_no_clr: String = conn
        .query_row(
            "SELECT reconciliation_status FROM sys_runtime_lineage WHERE org_id = ?1",
            rusqlite::params![org.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(desk_status_after_no_clr, "FENCED_RECONCILIATION_MODE");
    let desk_intent_state: String = conn
        .query_row(
            "SELECT state FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = ?2",
            rusqlite::params![org.as_str(), desk_cmd_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        desk_intent_state, "SENT_EXTERNAL_RECONCILED",
        "pending DISPATCHING intent MUST be reconciled via external receipt query"
    );

    // Now supply valid owner-signed SqliteSignedReconciliationClearance -> promotes cleanly!
    let desk_clr = SqliteSignedReconciliationClearance::sign(
        org.as_str().to_owned(),
        lin2.clone(),
        2,
        act.as_str().to_owned(),
        200_000,
        &token_sk,
    )
    .map_err(|e| e.to_string())?;
    let prom = claim_disaster_recovery_writer_sqlite(
        &conn,
        &mut cloned_anc,
        &cloned_vault,
        org.as_str(),
        lin2.clone(),
        &BTreeMap::new(),
        2,
        &desk_hap,
        "d-nonce",
        &desk_sig_hex,
        &token_sk.verifying_key(),
        Some(&desk_clr),
        |_| Ok(None),
        &token_sk,
        200_000,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(prom.origin_lineage_id, lin1);
    assert_eq!(prom.new_active_lineage_id, lin2);
    assert_eq!(prom.promoted_effect_seq, 2);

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
