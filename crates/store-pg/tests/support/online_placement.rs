//! Real control-plane placements and encrypted data-plane fixtures shared by online transfer tests.
use aifina_store_sqlite::migration_cdc::seed_sqlite_org_authority_and_epoch;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use aifina_store_sqlite::{SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL, adapters};
use sqlx::PgPool;
use std::path::Path;
use zeroize::Zeroizing;

pub(crate) fn init_sqlite_p23_conn(
    conn: &mut rusqlite::Connection,
    ten_id: &str,
    org_id: &str,
    epoch: i64,
    fence_state: &str,
    write_fenced: bool,
) -> Result<(), String> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    adapters::apply_data_plane_migrations(&tx).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES (?1, 1000, 'Org SQLite', 'ZZ', 'USD', 'LEGAL_ENTITY', ?2, ?3, 'ACTIVE', '{}')
         ON CONFLICT (id) DO UPDATE SET placement_epoch = excluded.placement_epoch, write_fence_state = 'ACTIVE'",
        rusqlite::params![org_id, ten_id, epoch],
    ).map_err(|e| e.to_string())?;
    seed_sqlite_org_authority_and_epoch(
        conn,
        org_id,
        epoch,
        &format!("lin_orig_{org_id}"),
        &format!("lin_orig_{org_id}"),
        1,
        1000,
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO sys_tenant_sync_seq (org_id, last_commit_seq) VALUES (?1, 0)",
        rusqlite::params![org_id],
    )
    .map_err(|e| e.to_string())?;
    if !write_fenced {
        conn.execute_batch(
            &aifina_testkit::journal_fixture::cash_and_receivable_accounts(org_id, "USD"),
        )
        .map_err(|e| format!("seed SQLite accounts: {e}"))?;
    }
    conn.execute(
        "UPDATE core_organization SET write_fence_state = ?2 WHERE id = ?1",
        rusqlite::params![org_id, fence_state],
    )
    .map_err(|e| e.to_string())?;
    if write_fenced {
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 0 WHERE org_id = ?1",
            rusqlite::params![org_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn bootstrap_sqlite_p23_encrypted(
    path: &Path,
    dek: &Zeroizing<[u8; 32]>,
    ten_id: &str,
    org_id: &str,
    epoch: i64,
    fence_state: &str,
    write_fenced: bool,
) -> Result<(), String> {
    let (mut conn, _guard) = open_hardened_connection(
        path,
        dek,
        false,
        SyncProfile::StrictPowerLoss,
        DeviceProfile::Desktop,
    )
    .map_err(|e| format!("open encrypted bootstrap: {e}"))?;
    init_sqlite_p23_conn(&mut conn, ten_id, org_id, epoch, fence_state, write_fenced)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn register_cp_org_placement(
    cp_pool: &PgPool,
    ten_id: &str,
    org_id: &str,
    pod_a: &str,
    db_a: &str,
    pod_b: &str,
    db_b: &str,
    epoch: i64,
) -> Result<(), String> {
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) VALUES ($1, 'usr_owner', 'Tenant', 'PRO') ON CONFLICT (id) DO NOTHING")
        .bind(ten_id).execute(cp_pool).await.map_err(|e| e.to_string())?;
    for (pod, db, tier) in [(pod_a, db_a, "SHARED_POD"), (pod_b, db_b, "DEDICATED_DB")] {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status)
             VALUES ($1, $2, '127.0.0.1:6432', '127.0.0.1:6433', $3, 100, 'ONLINE_ACCEPTING') ON CONFLICT (pod_id) DO NOTHING",
        ).bind(pod).bind(tier).bind(db).execute(cp_pool).await.map_err(|e| e.to_string())?;
    }
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, $4, 1, 1, $5, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    ).bind(org_id).bind(ten_id).bind(pod_a).bind(db_a).bind(epoch).execute(cp_pool).await.map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_runtime_authority_ledger (org_id, pod_id, placement_epoch, origin_lineage_id, active_writer_lineage_id, expected_writer_epoch, high_water_hlc)
         VALUES ($1, $2, $3, $4, $4, 1, '0') ON CONFLICT (org_id) DO NOTHING",
    ).bind(org_id).bind(pod_a).bind(epoch).bind(format!("lin_orig_{org_id}")).execute(cp_pool).await.map_err(|e| e.to_string())?;
    Ok(())
}
