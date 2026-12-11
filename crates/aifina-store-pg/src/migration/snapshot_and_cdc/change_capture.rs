use super::{
    BTreeMap, BTreeSet, MAX_MIGRATION_BATCH_ROWS, MigrationEndpoint, PgStoreError,
    TableMerkleVerifier, TenantTx, TenantTxPrologue, Value, Zeroizing, ack_cdc_pg, ack_cdc_sqlite,
    apply_cdc_pg, apply_cdc_sqlite, hash_canonical_row_blake3, migrator_ctx,
    open_sqlite_migrator_ro, poll_cdc_pg, poll_cdc_sqlite, read_table_verifiers, row_bucket_key,
    sync_target_verifiers_from_durable_state, table_meta,
};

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

/// Recomputes dirty buckets from one endpoint snapshot and publishes the digests after a successful read.
pub async fn recompute_dirty_buckets(
    ep: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    epoch: i64,
    verifiers: &mut BTreeMap<String, TableMerkleVerifier>,
    dirty_buckets: &BTreeSet<(String, String)>,
) -> Result<(), PgStoreError> {
    if dirty_buckets.is_empty() {
        return Ok(());
    }
    let mut tables = BTreeMap::<String, Vec<String>>::new();
    for (table, bucket) in dirty_buckets {
        tables
            .entry(table.clone())
            .or_default()
            .push(bucket.clone());
    }
    let tables = tables
        .into_iter()
        .map(|(table, keys)| (table, Some(keys)))
        .collect();
    let refreshed = read_table_verifiers(ep, tenant_id, org_id, epoch, tables).await?;
    for (table, key) in dirty_buckets {
        if let Some(verifier) = verifiers.get_mut(table) {
            verifier.bucket_digests.remove(key);
        }
    }
    for (table, fresh) in refreshed {
        verifiers
            .entry(table)
            .or_insert_with_key(|name| TableMerkleVerifier::new(name.clone()))
            .bucket_digests
            .extend(fresh.bucket_digests);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::precompute_table_buckets;
    use aifina_store_sqlite::migration_cdc::read_sqlite_table_canonical_rows;

    #[tokio::test]
    async fn dirty_buckets_refresh_selected_rows_and_clear_empty_buckets()
    -> Result<(), Box<dyn std::error::Error>> {
        let uri = "file:/aifina-migration-merkle-test?vfs=memdb";
        let db = rusqlite::Connection::open(uri)?;
        let endpoint = MigrationEndpoint::sqlite_plaintext(uri.into());
        let table = "sys_outbox";
        let org = "org_01J00000000000000000000401";
        let tenant = "ten_01J00000000000000000000401";
        db.execute_batch("CREATE TABLE sys_outbox(event_id TEXT, org_id TEXT, topic, payload_jcs, status, occurred_at_ms, created_at_ms, tx_xid);")?;
        for (owner, id) in [
            (org, "evt_01JAAA00000000000000000001"),
            (org, "evt_01JAAA00000000000000000002"),
            (org, "evt_01JBBB00000000000000000003"),
            (org, "evt_01JCCC00000000000000000004"),
            (
                "org_01J00000000000000000000402",
                "evt_01JAAA00000000000000000005",
            ),
        ] {
            db.execute("INSERT INTO sys_outbox VALUES (?1, ?2, 'sync', '{}', 'PENDING', 9007199254740993, 0, 0)", [id, owner])?;
        }
        let rows = read_sqlite_table_canonical_rows(&db, org, table)?;
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["occurred_at_ms"], "9007199254740993");
        let expected = precompute_table_buckets(table, &rows)?;
        // A sparse read must skip the invalid clean and sibling rows before canonicalization.
        db.execute("UPDATE sys_outbox SET occurred_at_ms = CAST(1 AS REAL) WHERE event_id = 'evt_01JCCC00000000000000000004' OR org_id <> ?1", [org])?;
        let dirty: BTreeSet<_> = ["01JAAA", "01JBBB", "01JGON"]
            .into_iter()
            .map(|key| (table.to_owned(), key.to_owned()))
            .collect();
        let mut stale = expected.clone();
        for (_, key) in &dirty {
            stale.bucket_digests.insert(key.clone(), [23; 32]);
        }
        let before = BTreeMap::from([(table.to_owned(), stale)]);
        let mut verifiers = before.clone();
        let mut invalid = dirty.clone();
        invalid.insert(("unknown_table".to_owned(), "absent".to_owned()));
        assert!(
            recompute_dirty_buckets(&endpoint, tenant, org, 1, &mut verifiers, &invalid)
                .await
                .is_err()
        );
        assert_eq!(verifiers, before);
        recompute_dirty_buckets(&endpoint, tenant, org, 1, &mut verifiers, &dirty).await?;
        assert_eq!(verifiers[table], expected);

        let unreachable = MigrationEndpoint::sqlite_plaintext("file:unused?vfs=missing".into());
        recompute_dirty_buckets(
            &unreachable,
            tenant,
            org,
            1,
            &mut verifiers,
            &BTreeSet::new(),
        )
        .await?;
        assert_eq!(verifiers[table], expected);
        Ok(())
    }
}
