//! Snapshot boundary coordination, chunked import (`T07 <= 500`), independent target
//! verification, and crash-safe bidirectional CDC capture/replay (`<= 500` batch, atomic
//! target receipt + durable digest co-commit + source ack).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::Value;
use sqlx::PgPool;
use zeroize::Zeroizing;

use crate::migration::digest_verifier::{
    TableMerkleVerifier, hash_canonical_row_blake3, precompute_table_buckets, row_bucket_key,
};
use crate::migration::snapshot_and_cdc_pg::{
    ack_cdc_pg, apply_cdc_pg, export_snapshot_pg, import_snapshot_pg, load_digest_state_pg,
    migrator_ctx, poll_cdc_pg, seed_digest_state_pg,
};
use crate::migration::snapshot_and_cdc_sqlite::{
    ack_cdc_sqlite, apply_cdc_sqlite, enable_cdc_sqlite, export_snapshot_sqlite,
    import_snapshot_sqlite, load_digest_state_sqlite, open_sqlite_migrator_ro, poll_cdc_sqlite,
    seed_digest_state_sqlite,
};
use crate::migration::table_io::{MIGRATION_TABLE_DAG, read_pg_table_canonical_rows, table_meta};
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantTx, TenantTxPrologue};

/// Maximum rows per snapshot import chunk or CDC poll batch (`T07` / contract `<= 500`).
pub const MAX_MIGRATION_BATCH_ROWS: usize = 500;

/// Source or target database endpoint for online `ModeMigration`.
#[derive(Clone)]
pub enum MigrationEndpoint {
    /// PostgreSQL 19 pod database connected via direct `aifina_migrator` pool (`:5432`).
    Pg {
        /// Direct `aifina_migrator` connection pool.
        migrator_pool: PgPool,
    },
    /// Standalone / On-Prem / Desktop SQLite WAL file (`STRICT`, `sqlite3mc 2.7.1` encrypted when `dek` is `Some`).
    Sqlite {
        /// Filesystem path to SQLite database file.
        db_path: PathBuf,
        /// Optional 256-bit `sqlite3mc` ChaCha20-Poly1305 DEK (required for production encrypted DBs).
        dek: Option<Zeroizing<[u8; 32]>>,
    },
}

impl MigrationEndpoint {
    /// Constructs an encrypted `sqlite3mc 2.7.1` migration endpoint.
    #[must_use]
    pub fn sqlite_encrypted(db_path: PathBuf, dek: Zeroizing<[u8; 32]>) -> Self {
        Self::Sqlite {
            db_path,
            dek: Some(dek),
        }
    }

    /// Constructs a plaintext SQLite migration endpoint (for unencrypted fixtures).
    #[must_use]
    pub fn sqlite_plaintext(db_path: PathBuf) -> Self {
        Self::Sqlite { db_path, dek: None }
    }
}

/// Consistent snapshot + exact CDC boundary exported after draining pre-capture writers.
#[derive(Debug, Clone)]
pub struct SnapshotPackage {
    /// Migrated organization ID.
    pub org_id: String,
    /// Owning tenant ID.
    pub tenant_id: String,
    /// Source placement epoch `N` at snapshot export time.
    pub source_epoch: i64,
    /// Every `cdc_seq` already committed into the snapshot view (idempotently deduplicated).
    pub covered_cdc_seqs: BTreeSet<i64>,
    /// Monotonic `sys_tenant_sync_seq` observed inside the snapshot TX.
    pub sync_seq: i64,
    /// Table rows in `MIGRATION_TABLE_DAG` order (canonical stringified numbers).
    pub tables: BTreeMap<String, Vec<Value>>,
    /// Precomputed two-phase ULID-bucket Merkle verifiers + XOR digests.
    pub verifiers: BTreeMap<String, TableMerkleVerifier>,
}

/// Crash-atomic persisted digest + baseline per-bucket Merkle state for one table.
#[derive(Debug, Clone)]
pub(crate) struct PersistedTableDigestState {
    pub table_name: String,
    pub row_count: usize,
    pub xor_digest: [u8; 32],
    pub dirty_buckets: Vec<String>,
    pub bucket_digests: BTreeMap<String, [u8; 32]>,
}

/// Single CDC row fetched from either PostgreSQL or SQLite source.
#[derive(Debug, Clone)]
pub struct CdcEventRow {
    /// Source monotonic CDC sequence (`applied_at IS NULL`).
    pub cdc_seq: i64,
    /// Target table name.
    pub table_name: String,
    /// `'I'`, `'U'`, or `'D'`.
    pub op_kind: String,
    /// Canonical primary key JSON object.
    pub pk_tuple: Value,
    /// Post-image JSON row (present for `'I'` and `'U'`).
    pub new_row: Option<Value>,
    /// Pre-image JSON row (present for `'U'` and `'D'`).
    pub old_row: Option<Value>,
}

/// Drains concurrent writers (`org:` advisory xact lock on PG, `BEGIN IMMEDIATE` on SQLite)
/// and enables CDC capture atomically BEFORE creating the consistent snapshot.
pub async fn enable_cdc_capture_drained(
    source: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    placement_epoch: i64,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    match source {
        MigrationEndpoint::Pg { migrator_pool } => {
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::write(migrator_ctx(tenant_id, org_id, placement_epoch)),
            )
            .await?;
            sqlx::query("SELECT axioma.set_org_cdc_capture($1, TRUE, $2)")
                .bind(org_id)
                .bind(now_ms)
                .execute(ttx.conn())
                .await
                .map_err(|e| {
                    PgStoreError::Backend(format!("pg set_org_cdc_capture failed: {e}"))
                })?;
            ttx.commit().await
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            enable_cdc_sqlite(db_path, dek.as_ref(), org_id, now_ms).await
        }
    }
}

/// Independently reads EVERY table in `MIGRATION_TABLE_DAG` directly from `ep` and computes
/// fresh two-phase ULID-bucket Merkle + XOR verifiers (never trusts source memory for target!).
pub async fn build_verifiers_from_endpoint(
    ep: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    epoch: i64,
) -> Result<BTreeMap<String, TableMerkleVerifier>, PgStoreError> {
    let tables: BTreeMap<String, Vec<Value>> = match ep {
        MigrationEndpoint::Pg { migrator_pool } => {
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::read(migrator_ctx(tenant_id, org_id, epoch)),
            )
            .await?;
            let mut out = BTreeMap::new();
            for &tbl in MIGRATION_TABLE_DAG {
                let rows = read_pg_table_canonical_rows(ttx.conn(), org_id, tbl, None).await?;
                out.insert(tbl.to_owned(), rows);
            }
            ttx.commit().await?;
            out
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            let path = db_path.clone();
            let dek_c = dek.as_ref().map(|k| Zeroizing::new(**k));
            let org = org_id.to_owned();
            tokio::task::spawn_blocking(move || {
                let conn = open_sqlite_migrator_ro(&path, dek_c.as_ref())?;
                let mut out = BTreeMap::new();
                for &tbl in MIGRATION_TABLE_DAG {
                    let rows =
                        aifina_store_sqlite::migration_cdc::read_sqlite_table_canonical_rows(
                            &conn, &org, tbl,
                        )
                        .map_err(PgStoreError::Backend)?;
                    out.insert(tbl.to_owned(), rows);
                }
                Ok::<_, PgStoreError>(out)
            })
            .await
            .map_err(|e| PgStoreError::Backend(format!("sqlite full verify join error: {e}")))??
        }
    };

    let mut verifiers = BTreeMap::new();
    for &tbl in MIGRATION_TABLE_DAG {
        let rows = tables.get(tbl).map(Vec::as_slice).unwrap_or(&[]);
        let v = precompute_table_buckets(tbl, rows).map_err(PgStoreError::Backend)?;
        verifiers.insert(tbl.to_owned(), v);
    }
    Ok(verifiers)
}

/// Exports a single consistent snapshot along with every `cdc_seq` already visible inside
/// that exact snapshot (`REPEATABLE READ READ ONLY` on PG, `BEGIN DEFERRED` WAL on SQLite).
pub async fn export_consistent_snapshot_with_boundary(
    source: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    source_epoch: i64,
) -> Result<SnapshotPackage, PgStoreError> {
    let (covered_cdc_seqs, tables, sync_seq) = match source {
        MigrationEndpoint::Pg { migrator_pool } => {
            export_snapshot_pg(migrator_pool, tenant_id, org_id, source_epoch).await?
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            let (cov, raw_tables, seq) =
                export_snapshot_sqlite(db_path, dek.as_ref(), org_id).await?;
            let mut map = BTreeMap::new();
            for (tbl, rows) in raw_tables {
                map.insert(tbl, rows);
            }
            (cov, map, seq)
        }
    };

    let mut verifiers = BTreeMap::new();
    for &tbl in MIGRATION_TABLE_DAG {
        let rows = tables.get(tbl).map(Vec::as_slice).unwrap_or(&[]);
        let v = precompute_table_buckets(tbl, rows).map_err(PgStoreError::Backend)?;
        verifiers.insert(tbl.to_owned(), v);
    }

    Ok(SnapshotPackage {
        org_id: org_id.to_owned(),
        tenant_id: tenant_id.to_owned(),
        source_epoch,
        covered_cdc_seqs,
        sync_seq,
        tables,
        verifiers,
    })
}

/// Imports `snap` into `target` in chunks of `<= 500` rows inside an org-scoped migrator
/// transaction (`SET LOCAL session_replication_role = replica` on PG while preserving `FORCE RLS`),
/// records `snap.covered_cdc_seqs` in `sys_migration_cdc_receipt`, independently verifies target
/// tables from `target`, and persists the crash-atomic baseline into `sys_migration_digest_state`.
pub async fn import_snapshot_scoped(
    target: &MigrationEndpoint,
    job_id: &str,
    snap: &SnapshotPackage,
    now_ms: i64,
) -> Result<BTreeMap<String, TableMerkleVerifier>, PgStoreError> {
    match target {
        MigrationEndpoint::Pg { migrator_pool } => {
            import_snapshot_pg(migrator_pool, job_id, snap, now_ms).await?;
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            import_snapshot_sqlite(db_path, dek.as_ref(), job_id, snap, now_ms).await?;
        }
    }

    let target_verifiers =
        build_verifiers_from_endpoint(target, &snap.tenant_id, &snap.org_id, snap.source_epoch)
            .await?;

    match target {
        MigrationEndpoint::Pg { migrator_pool } => {
            seed_digest_state_pg(
                migrator_pool,
                &snap.tenant_id,
                &snap.org_id,
                job_id,
                snap.source_epoch,
                &target_verifiers,
                now_ms,
            )
            .await?;
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            seed_digest_state_sqlite(
                db_path,
                dek.as_ref(),
                &snap.org_id,
                job_id,
                &target_verifiers,
                now_ms,
            )
            .await?;
        }
    }

    Ok(target_verifiers)
}

/// Loads crash-atomic durable target digest state (`row_count`, `xor_digest`, `dirty_buckets`,
/// and persisted per-bucket Merkle `bucket_digests`) from `target`'s `sys_migration_digest_state`
/// after a process restart/recovery so untouched populated buckets survive restart without drift.
pub async fn sync_target_verifiers_from_durable_state(
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    epoch: i64,
    target_verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    dirty_buckets: &mut BTreeSet<(String, String)>,
) -> Result<(), PgStoreError> {
    let persisted = match target {
        MigrationEndpoint::Pg { migrator_pool } => {
            load_digest_state_pg(migrator_pool, tenant_id, org_id, job_id, epoch).await?
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            load_digest_state_sqlite(db_path, dek.as_ref(), org_id, job_id).await?
        }
    };
    for st in persisted {
        let tbl = st.table_name;
        let entry = target_verifiers
            .entry(tbl.clone())
            .or_insert_with(|| TableMerkleVerifier::new(tbl.clone()));
        entry.row_count = st.row_count;
        entry.xor_digest = st.xor_digest;
        entry.bucket_digests = st.bucket_digests;
        for bk in st.dirty_buckets {
            dirty_buckets.insert((tbl.clone(), bk));
        }
    }
    Ok(())
}

/// Marks snapshot-covered boundary `cdc_seq` values as already applied on `source` without
/// double-toggling `source_verifiers` (since the exported snapshot already reflects them).
pub async fn ack_covered_boundary_on_source(
    source: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    source_epoch: i64,
    covered_cdc_seqs: &BTreeSet<i64>,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    if covered_cdc_seqs.is_empty() {
        return Ok(());
    }
    let all: Vec<i64> = covered_cdc_seqs.iter().copied().collect();
    for chunk in all.chunks(MAX_MIGRATION_BATCH_ROWS) {
        match source {
            MigrationEndpoint::Pg { migrator_pool } => {
                ack_cdc_pg(
                    migrator_pool,
                    tenant_id,
                    org_id,
                    source_epoch,
                    chunk,
                    now_ms,
                )
                .await?;
            }
            MigrationEndpoint::Sqlite { db_path, dek } => {
                ack_cdc_sqlite(db_path, dek.as_ref(), org_id, chunk, now_ms).await?;
            }
        }
    }
    Ok(())
}

/// Counts unapplied CDC log entries (`applied_at IS NULL`) on `source`.
pub async fn count_cdc_lag(
    source: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    placement_epoch: i64,
) -> Result<i64, PgStoreError> {
    match source {
        MigrationEndpoint::Pg { migrator_pool } => {
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::read(migrator_ctx(tenant_id, org_id, placement_epoch)),
            )
            .await?;
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM public.sys_migration_cdc_log
                 WHERE org_id = $1 AND applied_at IS NULL",
            )
            .bind(org_id)
            .fetch_one(ttx.conn())
            .await
            .map_err(|e| PgStoreError::Backend(format!("count pg cdc lag failed: {e}")))?;
            ttx.commit().await?;
            Ok(count)
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            let path = db_path.clone();
            let dek_c = dek.as_ref().map(|k| Zeroizing::new(**k));
            let org = org_id.to_owned();
            tokio::task::spawn_blocking(move || {
                let conn = open_sqlite_migrator_ro(&path, dek_c.as_ref())?;
                aifina_store_sqlite::migration_cdc::count_sqlite_cdc_lag(&conn, &org)
                    .map_err(PgStoreError::Backend)
            })
            .await
            .map_err(|e| PgStoreError::Backend(format!("sqlite lag join error: {e}")))?
        }
    }
}

/// Polls up to `limit` (`<= 500`) unapplied CDC rows from `source` (`WHERE applied_at IS NULL`),
/// applies them atomically on `target` together with `(org_id, job_id, cdc_seq)` receipt and
/// crash-atomic `sys_migration_digest_state` update, syncs target verifiers from durable state,
/// and THEN acknowledges on `source`.
#[allow(clippy::too_many_arguments)]
pub async fn poll_and_apply_cdc_batch(
    source: &MigrationEndpoint,
    target: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    limit: usize,
    source_verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    target_verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    dirty_buckets: &mut BTreeSet<(String, String)>,
    now_ms: i64,
    fault_kill_before_source_ack: bool,
) -> Result<usize, PgStoreError> {
    let capped = limit.clamp(1, MAX_MIGRATION_BATCH_ROWS);
    let batch = match source {
        MigrationEndpoint::Pg { migrator_pool } => {
            poll_cdc_pg(migrator_pool, tenant_id, org_id, source_epoch, capped).await?
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            poll_cdc_sqlite(db_path, dek.as_ref(), org_id, capped).await?
        }
    };
    if batch.is_empty() {
        return Ok(0);
    }

    let seqs: Vec<i64> = batch.iter().map(|r| r.cdc_seq).collect();
    let _applied_deltas = match target {
        MigrationEndpoint::Pg { migrator_pool } => {
            apply_cdc_pg(
                migrator_pool,
                tenant_id,
                org_id,
                job_id,
                source_epoch,
                &batch,
                now_ms,
            )
            .await?
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            apply_cdc_sqlite(
                db_path,
                dek.as_ref(),
                org_id,
                job_id,
                source_epoch,
                &batch,
                now_ms,
            )
            .await?
        }
    };

    if fault_kill_before_source_ack {
        return Err(PgStoreError::CutoverAborted(
            "fault_injected: worker killed between target CDC commit and source ack".to_owned(),
        ));
    }

    // Load crash-atomic target digest & dirty buckets directly from target DB so even a fresh
    // process after a crash between target commit and source ack recovers exact digest parity!
    sync_target_verifiers_from_durable_state(
        target,
        tenant_id,
        org_id,
        job_id,
        source_epoch,
        target_verifiers,
        dirty_buckets,
    )
    .await?;

    let acked = match source {
        MigrationEndpoint::Pg { migrator_pool } => {
            ack_cdc_pg(
                migrator_pool,
                tenant_id,
                org_id,
                source_epoch,
                &seqs,
                now_ms,
            )
            .await?
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            ack_cdc_sqlite(db_path, dek.as_ref(), org_id, &seqs, now_ms).await?
        }
    };
    for (tbl, op, old_r, new_r) in acked {
        if tbl == "sys_tenant_sync_seq" {
            continue;
        }
        let _ = table_meta(&tbl)?;
        update_verifier_delta(
            source_verifiers,
            dirty_buckets,
            &tbl,
            old_r.as_ref(),
            if op == "D" { None } else { new_r.as_ref() },
        )?;
    }
    Ok(batch.len())
}

/// Recomputes Merkle digests strictly for dirty `(table, bucket_key)` pairs (`>= 100x` faster cutover).
pub async fn recompute_dirty_buckets(
    ep: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    epoch: i64,
    verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    dirty_buckets: &BTreeSet<(String, String)>,
) -> Result<(), PgStoreError> {
    for (tbl, bucket) in dirty_buckets {
        let rows = match ep {
            MigrationEndpoint::Pg { migrator_pool } => {
                let mut ttx = TenantTx::begin(
                    migrator_pool,
                    TenantTxPrologue::read(migrator_ctx(tenant_id, org_id, epoch)),
                )
                .await?;
                let r = read_pg_table_canonical_rows(ttx.conn(), org_id, tbl, Some(bucket)).await?;
                ttx.commit().await?;
                r
            }
            MigrationEndpoint::Sqlite { db_path, dek } => {
                let path = db_path.clone();
                let dek_c = dek.as_ref().map(|k| Zeroizing::new(**k));
                let org = org_id.to_owned();
                let t = tbl.clone();
                let b = bucket.clone();
                tokio::task::spawn_blocking(move || {
                    let conn = open_sqlite_migrator_ro(&path, dek_c.as_ref())?;
                    let all = aifina_store_sqlite::migration_cdc::read_sqlite_table_canonical_rows(
                        &conn, &org, &t,
                    )
                    .map_err(PgStoreError::Backend)?;
                    Ok::<_, PgStoreError>(
                        all.into_iter()
                            .filter(|row| row_bucket_key(&t, row) == b)
                            .collect(),
                    )
                })
                .await
                .map_err(|e| {
                    PgStoreError::Backend(format!("sqlite bucket read join error: {e}"))
                })??
            }
        };
        let mut hashes = Vec::with_capacity(rows.len());
        for row in &rows {
            hashes.push(hash_canonical_row_blake3(tbl, row).map_err(PgStoreError::Backend)?);
        }
        hashes.sort_unstable();
        verifiers
            .entry(tbl.clone())
            .or_insert_with(|| TableMerkleVerifier::new(tbl.clone()))
            .recompute_bucket(bucket, &hashes);
    }
    Ok(())
}

fn update_verifier_delta(
    verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    dirty_buckets: &mut BTreeSet<(String, String)>,
    table_name: &str,
    old_row: Option<&Value>,
    new_row: Option<&Value>,
) -> Result<(), PgStoreError> {
    let verifier = verifiers
        .entry(table_name.to_owned())
        .or_insert_with(|| TableMerkleVerifier::new(table_name));
    if let Some(old) = old_row {
        let h = hash_canonical_row_blake3(table_name, old).map_err(PgStoreError::Backend)?;
        verifier.xor_toggle_row(&h);
        verifier.row_count = verifier.row_count.saturating_sub(1);
        dirty_buckets.insert((table_name.to_owned(), row_bucket_key(table_name, old)));
    }
    if let Some(new) = new_row {
        let h = hash_canonical_row_blake3(table_name, new).map_err(PgStoreError::Backend)?;
        verifier.xor_toggle_row(&h);
        verifier.row_count += 1;
        dirty_buckets.insert((table_name.to_owned(), row_bucket_key(table_name, new)));
    }
    Ok(())
}
