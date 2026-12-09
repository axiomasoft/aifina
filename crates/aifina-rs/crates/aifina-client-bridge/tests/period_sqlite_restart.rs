//! Native encrypted SQLite restart tests for period locks, PBU 22/Art. 54, UKD/ISF,
//! delta costing, rollback receipt/outbox counts, and authorizer guards.
use aifina_client_bridge::api::*;
use aifina_core::canonicalize_jcs_string;
use aifina_store_sqlite::{
    rusqlite::{OptionalExtension, params},
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    document_scenario::Call,
    period_scenario::{self, exercise_statutory_and_adjustments, tax_pack_seed::seed_tax_pack_sql},
};
use std::path::Path;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;

const PASSWORD: &str = "StoreTesting#2026!";

fn with_encrypted_conn<R>(
    store_dir: &Path,
    f: impl FnOnce(&aifina_store_sqlite::rusqlite::Connection) -> Result<R, String>,
) -> Result<R, String> {
    let ks = ThreeSlotKeystoreFile::read_from_file(&store_dir.join("standalone.aifina.keystore"))
        .map_err(|e| e.to_string())?;
    let bundle = ks
        .unlock_with_master_password(PASSWORD.as_bytes())
        .map_err(|e| e.to_string())?;
    let dek = bundle.dek_zeroizing();
    let (conn, _lock) = open_hardened_connection(
        &store_dir.join("standalone.aifina"),
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    f(&conn)
}

#[tokio::test]
async fn book_epoch_survives_native_restart() -> Result<(), String> {
    let (_root, dir, seal, org, init) = initialize().await?;
    let core = init.core;
    let first = dispatch_command(&core, envelope(&org, period_scenario::close())?)
        .await
        .map_err(|e| e.to_string())?;
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);
    let reopened = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;
    period_scenario::verify(
        &first.cmd_receipt_id,
        async |call| {
            let r = dispatch_command(&reopened, envelope(&org, call)?)
                .await
                .map_err(|e| e.to_string())?;
            Ok((r.cmd_receipt_id, r.idempotency_replayed))
        },
        callbacks!(query, reopened),
    )
    .await?;
    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// `fin.vat_register#page` walks the register by keyset cursor and meets every row once, in the
/// order of the unpaged read.
async fn verify_vat_register_paging(
    read: impl AsyncFn(&str, serde_json::Value) -> Result<serde_json::Value, String>,
) -> Result<(), String> {
    let ids = |rows: &serde_json::Value| -> Result<Vec<String>, String> {
        rows.as_array()
            .ok_or("rows must be an array")?
            .iter()
            .map(|r| Ok(r["id"].as_str().ok_or("id")?.to_owned()))
            .collect()
    };
    let all = ids(&read("fin.vat_register", serde_json::json!({})).await?)?;
    if all.len() < 2 {
        return Err("scenario must leave more than one VAT register row".to_owned());
    }
    let mut walked = Vec::new();
    let mut filters = serde_json::json!({"pageSize": 1});
    for _ in 0..=all.len() {
        let page = read("fin.vat_register#page", filters.clone()).await?;
        walked.extend(ids(&page["data"])?);
        match page["nextCursor"].as_str() {
            Some(cursor) => filters["cursor"] = cursor.into(),
            None => break,
        }
    }
    if walked == all {
        Ok(())
    } else {
        Err(format!("cursor walk {walked:?} differs from {all:?}"))
    }
}

#[tokio::test]
async fn statutory_ukd_isf_and_cost_adjustment_survive_native_restart() -> Result<(), String> {
    let (root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);

    // Install verified tax pack rules into the encrypted standalone DB before reopening.
    with_encrypted_conn(&root.path().join("store"), |conn| {
        conn.execute_batch(&seed_tax_pack_sql())
            .map_err(|e| e.to_string())
    })?;

    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    let scenario = exercise_statutory_and_adjustments(
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
    )
    .await?;

    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);

    let reopened = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;

    scenario
        .verify_restart(
            callbacks!(dispatch, reopened, org),
            callbacks!(query, reopened),
        )
        .await?;
    verify_vat_register_paging(callbacks!(query, reopened)).await?;

    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(reopened);

    // Direct SQLite audit: rollback left 0 receipt/outbox rows, committed commands left 1 each,
    // and authorizer + BFO triggers block forged writes.
    with_encrypted_conn(&root.path().join("store"), |conn| {
        let available: i64 = conn
            .query_row(
                "SELECT MIN(recorded_at) FROM fin_statutory_policy_version WHERE org_id=?1",
                [org.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let as_of = |at| {
            conn.query_row(
                include_str!("../../aifina-store-sqlite/sql/periods/queries/read_policy.sql"),
                params![org.as_str(), "2026-05-19", at],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())
        };
        assert!(as_of(available - 1)?.is_none());
        assert!(as_of(available)?.is_some());
        assert!(
            conn.execute(
                "DELETE FROM fin_statutory_policy_version WHERE org_id=?1",
                [org.as_str()]
            )
            .is_err()
        );
        let count = |sql: &str, key: &str| -> Result<i64, String> {
            conn.query_row(sql, params![org.as_str(), key], |r| r.get(0))
                .map_err(|e| e.to_string())
        };
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
                "metadata-contract-isf-atomic-rollback"
            )?,
            0
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sync_outbox WHERE org_id=?1 AND idempotency_key=?2",
                "metadata-contract-isf-atomic-rollback"
            )?,
            0
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
                "metadata-contract-late-sme-2024"
            )?,
            1
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sync_outbox WHERE org_id=?1 AND idempotency_key=?2",
                "metadata-contract-freight-50m"
            )?,
            1
        );
        assert!(
            conn.execute(
                "UPDATE fin_period_lock SET lock_status='OPEN', lock_epoch=5 WHERE period_id='2024-11'",
                []
            )
            .err()
            .is_some_and(|e| e.to_string().contains("ERR_SEALED_BFO_IMMUTABLE"))
        );
        assert!(
            conn.execute("DELETE FROM fin_tax_amended_delta", [])
                .err()
                .is_some_and(|e| e.to_string().contains("not authorized"))
        );
        assert!(
            conn.execute("DELETE FROM fin_tax_amended_snapshot_link", [])
                .err()
                .is_some_and(|e| e.to_string().contains("not authorized"))
        );
        Ok(())
    })?;
    Ok(())
}
