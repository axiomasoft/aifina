//! Offline Sync (`sys_tenant_sync_seq`, `(server_commit_seq, id)` Delta-Pull, PG 19 T14
//! TCP RST replay, `409` conflict archival / 0 LWW, `Cloud-Offline` 409) & Resumable 1 MiB CAS.

use std::sync::Arc;

use aifina_core::{ActorId, OrgId, TenantId};
use aifina_store_pg::{
    CAS_CHUNK_BYTES, DeltaPage, OfflineOutboxPushItem, OfflineSyncOperation, PlacementRouter,
    PoolProfile, PullCursor, SyncChangelogDraft, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    commit_tenant_tx_with_sync_seq, pull_tenant_deltas, push_outbox_t14_idempotent,
};
use aifina_store_sqlite::migration_cdc::{
    OfflineSyncOperation as SqOp, archive_sync_conflict, assert_sqlite_sync_operation_allowed,
};
use hyper::{Method, StatusCode};
use serde_json::json;

use super::fixtures::{
    TempDirGuard, TestDatabases, bootstrap_source, bootstrap_sqlite_p23, register_cp_org_placement,
    seed_pg_org_and_accounts, send_http_req, start_live_http,
};

#[tokio::test]
async fn offline_sync_t14_conflicts_cloud_offline_and_resumable_cas_1mib() -> Result<(), String> {
    let pg = TestDatabases::migration("offline_sync", None).await?;
    let su_src = bootstrap_source(&pg).await?;
    let tmp = TempDirGuard::new("sync")?;

    let cp_pool = pg
        .pool(pg.src_db, PoolProfile::ControlPlaneRuntime, 8)
        .await?;
    let rt_pool = pg.pool(pg.src_db, PoolProfile::HttpOltp, 8).await?;

    let ten = TenantId::parse("ten_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let org = OrgId::parse("org_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let act = ActorId::parse("usr_01J00000000000000000000501").map_err(|e| e.to_string())?;

    seed_pg_org_and_accounts(&su_src, ten.as_str(), org.as_str(), 1, "ACTIVE", false).await?;
    register_cp_org_placement(
        &cp_pool,
        ten.as_str(),
        org.as_str(),
        "pod_s1",
        pg.src_db,
        "pod_d2",
        "aifina_p23_sync_unused",
        1,
    )
    .await?;

    let prologue = TenantPrologueCtx {
        tenant_id: ten.as_str().to_owned(),
        org_id: org.as_str().to_owned(),
        actor_id: act.as_str().to_owned(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };

    // 1. TenantTx final step bumps sys_tenant_sync_seq + Delta-Pull keyset paging
    for i in 1..=3usize {
        let tx = TenantTx::begin(&rt_pool, TenantTxPrologue::write(prologue.clone()))
            .await
            .map_err(|e| e.to_string())?;
        commit_tenant_tx_with_sync_seq(
            tx,
            &[SyncChangelogDraft {
                entity_table: "doc_header".to_owned(),
                id: format!("doc_01J0000000000000000000060{i}"),
                op_kind: "UPSERT".to_owned(),
                row_version: 1,
                payload_jcs: json!({ "seq": i.to_string() }).to_string(),
            }],
            1000 + i as i64,
        )
        .await
        .map_err(|e| e.to_string())?;
    }
    let mut r_tx = TenantTx::begin(&rt_pool, TenantTxPrologue::read(prologue.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let page1 = pull_tenant_deltas(
        r_tx.conn(),
        org.as_str(),
        &PullCursor {
            server_commit_seq: 0,
            last_entity_id: String::new(),
        },
        2,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(page1.has_more && page1.items.len() == 2);
    let page2 = pull_tenant_deltas(r_tx.conn(), org.as_str(), &page1.next_cursor, 2)
        .await
        .map_err(|e| e.to_string())?;
    assert!(!page2.has_more && page2.items.len() == 1);
    r_tx.commit().await.map_err(|e| e.to_string())?;

    // 2. PG 19 T14 Outbox Push + simulated TCP RST identical replay + stale lock 409 conflict archival (0 LWW!)
    let payload_jcs = "{\"draft\":\"ok\"}".to_owned();
    let item = OfflineOutboxPushItem {
        idempotency_key: "idem-sync-push-1".to_owned(),
        command_type: "UPSERT_DRAFT".to_owned(),
        target_entity_id: "doc_01J00000000000000000000699".to_owned(),
        entity_table: "doc_header".to_owned(),
        expected_lock_version: None,
        command_payload_jcs: payload_jcs.clone(),
        payload_sha256: "ab".repeat(32),
    };
    let tx1 = TenantTx::begin(&rt_pool, TenantTxPrologue::write(prologue.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let out1 = push_outbox_t14_idempotent(tx1, &item, 1_700_000_000, 1_700_000_000_000)
        .await
        .map_err(|p| p.detail)?;
    assert!(!out1.replayed && out1.status_code == 200);

    let tx2 = TenantTx::begin(&rt_pool, TenantTxPrologue::write(prologue.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let out2 = push_outbox_t14_idempotent(tx2, &item, 1_700_000_001, 1_700_000_001_000)
        .await
        .map_err(|p| p.detail)?;
    assert!(out2.replayed && out2.response_jcs == out1.response_jcs);

    let stale = OfflineOutboxPushItem {
        idempotency_key: "idem-sync-push-stale".to_owned(),
        expected_lock_version: Some(99),
        ..item
    };
    let tx3 = TenantTx::begin(&rt_pool, TenantTxPrologue::write(prologue.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let conflict_err =
        push_outbox_t14_idempotent(tx3, &stale, 1_700_000_002, 1_700_000_002_000).await;
    assert!(
        matches!(conflict_err, Err(ref p) if p.code == "aifina.sync.version_conflict" && p.status == 409)
    );

    // M5 regression: two concurrent offline edits with DISTINCT idempotency keys targeting the SAME entity
    // at the same `expected_lock_version` MUST serialize on advisory+row lock so strictly 1 wins and 1 gets 409!
    {
        let target_fresh = "doc_01J00000000000000000000777";
        let item_a = OfflineOutboxPushItem {
            idempotency_key: "idem-m5-race-fresh-a".to_owned(),
            command_type: "UPSERT_DRAFT".to_owned(),
            target_entity_id: target_fresh.to_owned(),
            entity_table: "doc_header".to_owned(),
            expected_lock_version: None,
            command_payload_jcs: "{\"who\":\"A\"}".to_owned(),
            payload_sha256: "11".repeat(32),
        };
        let item_b = OfflineOutboxPushItem {
            idempotency_key: "idem-m5-race-fresh-b".to_owned(),
            command_type: "UPSERT_DRAFT".to_owned(),
            target_entity_id: target_fresh.to_owned(),
            entity_table: "doc_header".to_owned(),
            expected_lock_version: None,
            command_payload_jcs: "{\"who\":\"B\"}".to_owned(),
            payload_sha256: "22".repeat(32),
        };
        let txa = TenantTx::begin(&rt_pool, TenantTxPrologue::write(prologue.clone()))
            .await
            .map_err(|e| e.to_string())?;
        let txb = TenantTx::begin(&rt_pool, TenantTxPrologue::write(prologue.clone()))
            .await
            .map_err(|e| e.to_string())?;
        let (ra, rb) = tokio::join!(
            push_outbox_t14_idempotent(txa, &item_a, 1_700_000_010, 1_700_000_010_000),
            push_outbox_t14_idempotent(txb, &item_b, 1_700_000_010, 1_700_000_010_001),
        );
        let ok_cnt = usize::from(ra.is_ok()) + usize::from(rb.is_ok());
        let conflict_cnt = usize::from(
            matches!(ra, Err(ref p) if p.code == "aifina.sync.version_conflict" && p.status == 409),
        ) + usize::from(
            matches!(rb, Err(ref p) if p.code == "aifina.sync.version_conflict" && p.status == 409),
        );
        assert_eq!(
            (ok_cnt, conflict_cnt),
            (1, 1),
            "M5: concurrent None-version race MUST yield strictly 1 Ok and 1 409 conflict"
        );

        // Now race two distinct keys at `expected_lock_version: Some(1)` -> strictly 1 Ok, 1 409!
        let item_u1 = OfflineOutboxPushItem {
            idempotency_key: "idem-m5-race-v1-a".to_owned(),
            expected_lock_version: Some(1),
            command_payload_jcs: "{\"who\":\"A2\"}".to_owned(),
            payload_sha256: "33".repeat(32),
            ..item_a
        };
        let item_u2 = OfflineOutboxPushItem {
            idempotency_key: "idem-m5-race-v1-b".to_owned(),
            expected_lock_version: Some(1),
            command_payload_jcs: "{\"who\":\"B2\"}".to_owned(),
            payload_sha256: "44".repeat(32),
            ..item_b
        };
        let txu1 = TenantTx::begin(&rt_pool, TenantTxPrologue::write(prologue.clone()))
            .await
            .map_err(|e| e.to_string())?;
        let txu2 = TenantTx::begin(&rt_pool, TenantTxPrologue::write(prologue.clone()))
            .await
            .map_err(|e| e.to_string())?;
        let (ru1, ru2) = tokio::join!(
            push_outbox_t14_idempotent(txu1, &item_u1, 1_700_000_011, 1_700_000_011_000),
            push_outbox_t14_idempotent(txu2, &item_u2, 1_700_000_011, 1_700_000_011_001),
        );
        let u_ok = usize::from(ru1.is_ok()) + usize::from(ru2.is_ok());
        let u_conf = usize::from(
            matches!(ru1, Err(ref p) if p.code == "aifina.sync.version_conflict" && p.status == 409),
        ) + usize::from(
            matches!(ru2, Err(ref p) if p.code == "aifina.sync.version_conflict" && p.status == 409),
        );
        assert_eq!(
            (u_ok, u_conf),
            (1, 1),
            "M5: concurrent Some(1)-version race MUST yield strictly 1 Ok and 1 409 conflict"
        );
    }

    // 3. SQLite Cloud-Offline (CLOUD_REPLICA) 409 matrix + conflict archive
    let sq_path = tmp.path.join("offline_sync.sqlite");
    bootstrap_sqlite_p23(&sq_path, ten.as_str(), org.as_str(), 1, "ACTIVE", false)?;
    {
        let conn = rusqlite::Connection::open(&sq_path).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO sync_cursor (org_id, mode, placement_epoch, writer_epoch, server_commit_seq, last_entity_id, last_synced_at_ms)
             VALUES (?1, 'CLOUD_REPLICA', 1, 1, 3, '', 1000)",
            rusqlite::params![org.as_str()],
        ).map_err(|e| e.to_string())?;
        for op in [
            SqOp::FiscalNumbering,
            SqOp::PostDocument,
            SqOp::ReverseEntry,
            SqOp::ClosePeriod,
        ] {
            let err = assert_sqlite_sync_operation_allowed(&conn, org.as_str(), op);
            assert!(
                matches!(err, Err(ref p) if p.code == "aifina.sync.offline_authority_required" && p.status == 409)
            );
        }
        assert!(
            assert_sqlite_sync_operation_allowed(&conn, org.as_str(), SqOp::UpsertDraft).is_ok()
        );
        archive_sync_conflict(
            &conn,
            org.as_str(),
            "cnf_1",
            "idem-sync-push-stale",
            "doc_01J00000000000000000000699",
            &payload_jcs,
            "{\"v\":1}",
            Some("doc_fork_1"),
            1001,
        )?;
    }

    // 4. Resumable 1 MiB CAS Upload (HEAD, PATCH chunks + X-Chunk-Blake3, GET Range 206 / 416) over live Axum
    let router = Arc::new(PlacementRouter::with_control_plane(cp_pool));
    router.register_pod_pools(
        "pod_s1",
        rt_pool.clone(),
        pg.pool(pg.src_db, PoolProfile::ReadOnlyStandby, 4).await?,
    );
    let (addr, bearer, stop_tok, srv_h) =
        start_live_http(router, ten, org.clone(), act, &tmp.path.join("cas_srv")).await?;

    resumable_upload::verify_resumable_upload(addr, &bearer).await?;
    // 6. M6 regression: normal HTTP CommandBus write (`POST /api/v1/org/switch`)
    // MUST automatically publish to `sys_tenant_sync_seq` & `sync_entity_changelog` visible via `GET /api/v1/sync/deltas`!
    let (st_d0, d0_body) = send_http_req(
        addr,
        Method::GET,
        "/api/v1/sync/deltas?limit=500",
        &bearer,
        &[],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_d0, StatusCode::OK);
    let before: DeltaPage = serde_json::from_value(d0_body).map_err(|e| e.to_string())?;
    assert!(!before.has_more);
    let cursor = before.next_cursor;

    let (st_op, op_body) = send_http_req(
        addr,
        Method::POST,
        "/api/v1/org/switch",
        &bearer,
        &[
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-m6-delta-pub"),
        ],
        json!({ "orgId": org.as_str() }).to_string().into_bytes(),
    )
    .await?;
    assert_eq!(st_op, StatusCode::OK, "org switch failed: {op_body}");
    let receipt_id = op_body["meta"]["cmdReceiptId"]
        .as_str()
        .ok_or("org switch returned no receipt")?;

    let (st_d1, d1_body) = send_http_req(
        addr,
        Method::GET,
        &format!(
            "/api/v1/sync/deltas?serverCommitSeq={}&lastEntityId={}&limit=50",
            cursor.server_commit_seq, cursor.last_entity_id
        ),
        &bearer,
        &[],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_d1, StatusCode::OK);
    let after: DeltaPage = serde_json::from_value(d1_body).map_err(|e| e.to_string())?;
    assert!(
        after
            .items
            .iter()
            .any(|item| item.entity_table == "cmd_receipt"
                && item.id == receipt_id
                && item.server_commit_seq > cursor.server_commit_seq),
        "committed receipt {receipt_id} missing from delta page: {after:?}"
    );

    // 7. M7 regression: `POST /api/v1/sync/push` routes through `CommandBus` and MUST reject disallowed
    // offline commands (`POST_DOCUMENT`) even when client omits `syncMode` and `operation`!
    let (st_deny, deny_body) = send_http_req(
        addr,
        Method::POST,
        "/api/v1/sync/push",
        &bearer,
        &[
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-m7-forbid-post"),
        ],
        serde_json::to_vec(&json!({
            "idempotencyKey": "idem-m7-forbid-post",
            "commandType": "POST_DOCUMENT",
            "targetEntityId": "doc_01J00000000000000000000901",
            "entityTable": "doc_header",
            "commandPayloadJcs": "{\"status\":\"POSTED\"}",
            "payloadSha256": "aa".repeat(32),
        }))
        .unwrap_or_default(),
    )
    .await?;
    assert_eq!(
        st_deny,
        StatusCode::CONFLICT,
        "M7: disallowed sync commandType MUST be rejected with 409 even without syncMode/operation: {deny_body}"
    );
    assert_eq!(
        deny_body.get("code").and_then(|v| v.as_str()),
        Some("aifina.sync.offline_authority_required")
    );

    let (st_allow, allow_body) = send_http_req(
        addr,
        Method::POST,
        "/api/v1/sync/push",
        &bearer,
        &[
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-m7-allow-draft"),
        ],
        serde_json::to_vec(&json!({
            "idempotencyKey": "idem-m7-allow-draft",
            "commandType": "UPSERT_DRAFT",
            "targetEntityId": "doc_01J00000000000000000000902",
            "entityTable": "doc_header",
            "commandPayloadJcs": "{\"draft\":\"via_cmd_bus\"}",
            "payloadSha256": "bb".repeat(32),
        }))
        .unwrap_or_default(),
    )
    .await?;
    assert_eq!(
        st_allow,
        StatusCode::OK,
        "M7: allowed UPSERT_DRAFT via CommandBus MUST succeed: {allow_body}"
    );

    let _ = OfflineSyncOperation::FiscalNumbering;
    stop_tok.cancel();
    let _ = srv_h.await;
    Ok(())
}

#[path = "offline_sync_cas/resumable_upload.rs"]
mod resumable_upload;
