//! Endpoint fencing, epoch promotion, parity/ledger/FK/sequence verification helpers
//! shared by `cutover_and_recovery.rs`.

use std::collections::BTreeMap;
use std::time::Instant;

use crate::migration::cutover_and_recovery::{
    CUTOVER_BUDGET_MS, CUTOVER_LOCK_WAIT_MS, remaining_budget_ms, statement_cap_ms,
};
use crate::migration::digest_verifier::{
    TableMerkleVerifier, verify_ledger_balance_and_seals_pg,
    verify_ledger_balance_and_seals_sqlite, verify_pg_referential_integrity,
};
use crate::migration::snapshot_and_cdc::MigrationEndpoint;
use crate::migration::snapshot_and_cdc_pg::migrator_ctx;
use crate::migration::snapshot_and_cdc_sqlite::open_sqlite_migrator;
use crate::migration::table_io::MIGRATION_TABLE_DAG;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantTx, TenantTxPrologue};

#[allow(clippy::too_many_arguments)]
pub(crate) async fn fence_source_bounded(
    ep: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    epoch: i64,
    org_fence_state: &str,
    reason: Option<&str>,
    write_fenced: bool,
    started_at: Instant,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    match ep {
        MigrationEndpoint::Pg { migrator_pool } => {
            let rem = remaining_budget_ms(started_at, CUTOVER_BUDGET_MS).max(1);
            let stmt_ms = statement_cap_ms(rem);
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::write(migrator_ctx(tenant_id, org_id, epoch)),
            )
            .await?;
            sqlx::query("SELECT set_config('lock_timeout', $1, true)")
                .bind(format!("{CUTOVER_LOCK_WAIT_MS}ms"))
                .execute(ttx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            sqlx::query("SELECT set_config('statement_timeout', $1, true)")
                .bind(format!("{stmt_ms}ms"))
                .execute(ttx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            sqlx::query("SELECT axioma.set_org_write_fence($1, $2, $3, $4, $5)")
                .bind(org_id)
                .bind(write_fenced)
                .bind(org_fence_state)
                .bind(reason)
                .bind(now_ms)
                .execute(ttx.conn())
                .await
                .map_err(|e| {
                    PgStoreError::CutoverAborted(format!("pg set_org_write_fence: {e}"))
                })?;
            ttx.commit().await
        }
        MigrationEndpoint::Sqlite { db_path } => {
            let path = db_path.clone();
            let org = org_id.to_owned();
            let st = org_fence_state.to_owned();
            let rsn = reason.map(str::to_owned);
            tokio::task::spawn_blocking(move || {
                let conn = open_sqlite_migrator(&path)?;
                aifina_store_sqlite::migration_cdc::set_sqlite_write_fence(
                    &conn,
                    &org,
                    write_fenced,
                    &st,
                    rsn.as_deref(),
                    now_ms,
                )
                .map_err(PgStoreError::CutoverAborted)
            })
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?
        }
    }
}

pub(crate) async fn promote_target_and_seal_source(
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    new_epoch: i64,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    match target {
        MigrationEndpoint::Pg { migrator_pool } => {
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::write(migrator_ctx(tenant_id, org_id, new_epoch)),
            )
            .await?;
            sqlx::query("SELECT axioma.promote_org_local_epoch($1, $2, $3)")
                .bind(org_id)
                .bind(new_epoch)
                .bind(now_ms)
                .execute(ttx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(format!("pg promote_org_local_epoch: {e}")))?;
            ttx.commit().await?;
        }
        MigrationEndpoint::Sqlite { db_path } => {
            let path = db_path.clone();
            let org = org_id.to_owned();
            tokio::task::spawn_blocking(move || {
                let conn = open_sqlite_migrator(&path)?;
                aifina_store_sqlite::migration_cdc::promote_sqlite_local_epoch(
                    &conn, &org, new_epoch, now_ms,
                )
                .map_err(PgStoreError::Backend)
            })
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))??;
        }
    }

    fence_source_bounded(
        source,
        tenant_id,
        org_id,
        (new_epoch - 1).max(1),
        "MOVED_READ_ONLY",
        Some("MOVED_TO_NEW_PLACEMENT"),
        true,
        Instant::now(),
        now_ms,
    )
    .await
}

pub(crate) async fn verify_full_parity_and_integrity(
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    source_epoch: i64,
    source_verifiers: &BTreeMap<String, TableMerkleVerifier>,
    target_verifiers: &BTreeMap<String, TableMerkleVerifier>,
) -> Result<i128, PgStoreError> {
    for &tbl in MIGRATION_TABLE_DAG {
        let sv = source_verifiers.get(tbl).ok_or_else(|| {
            PgStoreError::CutoverAborted(format!("missing source verifier `{tbl}`"))
        })?;
        let tv = target_verifiers.get(tbl).ok_or_else(|| {
            PgStoreError::CutoverAborted(format!("missing target verifier `{tbl}`"))
        })?;
        if sv.row_count != tv.row_count {
            return Err(PgStoreError::CutoverAborted(format!(
                "row count mismatch on `{tbl}`: src={} <> dst={}",
                sv.row_count, tv.row_count
            )));
        }
        if sv.xor_digest != tv.xor_digest || sv.root_blake3() != tv.root_blake3() {
            return Err(PgStoreError::CutoverAborted(format!(
                "Merkle BLAKE3 / H_table digest mismatch on `{tbl}`"
            )));
        }
    }

    let (src_dr, _) = check_ledger_and_fk(source, tenant_id, org_id, source_epoch).await?;
    let (dst_dr, _) = check_ledger_and_fk(target, tenant_id, org_id, source_epoch).await?;
    if src_dr != dst_dr {
        return Err(PgStoreError::CutoverAborted(format!(
            "source/target Dr total mismatch: {src_dr} <> {dst_dr}"
        )));
    }
    let src_seq = read_sync_seq(source, tenant_id, org_id, source_epoch).await?;
    let dst_seq = read_sync_seq(target, tenant_id, org_id, source_epoch).await?;
    if dst_seq < src_seq {
        return Err(PgStoreError::CutoverAborted(format!(
            "sync_seq regression on target: dst={dst_seq} < src={src_seq}"
        )));
    }
    Ok(dst_dr)
}

async fn check_ledger_and_fk(
    ep: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    epoch: i64,
) -> Result<(i128, i128), PgStoreError> {
    match ep {
        MigrationEndpoint::Pg { migrator_pool } => {
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::read(migrator_ctx(tenant_id, org_id, epoch)),
            )
            .await?;
            let totals = verify_ledger_balance_and_seals_pg(ttx.conn(), org_id).await?;
            verify_pg_referential_integrity(ttx.conn(), org_id).await?;
            ttx.commit().await?;
            Ok(totals)
        }
        MigrationEndpoint::Sqlite { db_path } => {
            let path = db_path.clone();
            let org = org_id.to_owned();
            tokio::task::spawn_blocking(move || {
                let conn = open_sqlite_migrator(&path)?;
                aifina_store_sqlite::migration_cdc::verify_sqlite_foreign_keys(&conn)
                    .map_err(PgStoreError::CutoverAborted)?;
                verify_ledger_balance_and_seals_sqlite(&conn, &org)
            })
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?
        }
    }
}

pub(crate) async fn read_sync_seq(
    ep: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    epoch: i64,
) -> Result<i64, PgStoreError> {
    query_ep_scalar_i64(
        ep,
        tenant_id,
        org_id,
        epoch,
        "SELECT COALESCE((SELECT last_commit_seq FROM public.sys_tenant_sync_seq WHERE org_id = $1), 0)",
        "SELECT COALESCE((SELECT last_commit_seq FROM sys_tenant_sync_seq WHERE org_id = ?1), 0)",
    )
    .await
}

pub(crate) async fn max_cdc_seq(
    ep: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    epoch: i64,
) -> Result<i64, PgStoreError> {
    query_ep_scalar_i64(
        ep,
        tenant_id,
        org_id,
        epoch,
        "SELECT COALESCE(MAX(cdc_seq), 0) FROM public.sys_migration_cdc_log WHERE org_id = $1",
        "SELECT COALESCE(MAX(cdc_seq), 0) FROM sys_migration_cdc_log WHERE org_id = ?1",
    )
    .await
}

async fn query_ep_scalar_i64(
    ep: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    epoch: i64,
    pg_sql: &'static str,
    sqlite_sql: &'static str,
) -> Result<i64, PgStoreError> {
    match ep {
        MigrationEndpoint::Pg { migrator_pool } => {
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::read(migrator_ctx(tenant_id, org_id, epoch)),
            )
            .await?;
            let v: i64 = sqlx::query_scalar(pg_sql)
                .bind(org_id)
                .fetch_one(ttx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            ttx.commit().await?;
            Ok(v)
        }
        MigrationEndpoint::Sqlite { db_path } => {
            let path = db_path.clone();
            let org = org_id.to_owned();
            tokio::task::spawn_blocking(move || {
                let conn = open_sqlite_migrator(&path)?;
                conn.query_row(sqlite_sql, rusqlite::params![&org], |r| r.get(0))
                    .map_err(|e| PgStoreError::Backend(e.to_string()))
            })
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?
        }
    }
}
