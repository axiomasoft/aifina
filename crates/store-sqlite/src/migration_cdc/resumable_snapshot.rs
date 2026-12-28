//! Resumable chunked snapshot staging, SHA-256 verification, atomic tail delta
//! application, and local cursor commit inside a single SQLite `BEGIN IMMEDIATE` transaction.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use super::verify_sqlite_foreign_keys;

/// A single indexed snapshot block with its expected SHA-256 hex digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotBlock {
    /// Zero-based block index within the snapshot.
    pub index: usize,
    /// Raw block payload bytes.
    pub payload: Vec<u8>,
    /// Lowercase SHA-256 hex digest of `payload`.
    pub sha256_hex: String,
}

/// Manifest describing a complete resumable snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotManifest {
    /// Organization identifier owning this snapshot.
    pub org_id: String,
    /// Unique snapshot identifier.
    pub snapshot_id: String,
    /// Expected lowercase SHA-256 hex digest of the concatenated snapshot payload.
    pub expected_sha256_hex: String,
    /// Server commit sequence captured by the snapshot boundary.
    pub target_cursor: i64,
    /// Total number of blocks expected (`0..total_blocks`).
    pub total_blocks: usize,
    /// Schema version string recorded with the local cursor.
    pub schema_version: String,
}

/// A tail delta captured after the snapshot boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotTailDelta {
    /// Monotonic server commit sequence number.
    pub seq: i64,
    /// Target entity table name.
    pub entity_table: String,
    /// Entity primary key identifier.
    pub entity_id: String,
    /// Operation kind (`"UPSERT"` or `"DELETE"`).
    pub op_kind: String,
    /// Canonical JCS payload string.
    pub payload_jcs: String,
}

/// Result returned after atomically committing a verified snapshot, tail deltas, and cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotApplyResult {
    /// Snapshot identifier that was committed.
    pub snapshot_id: String,
    /// Verified lowercase SHA-256 hex digest of the full snapshot payload.
    pub content_sha256_hex: String,
    /// Final local cursor committed to `sys_sync_local_cursor`.
    pub committed_cursor: i64,
    /// Number of staged blocks assembled.
    pub applied_blocks: usize,
    /// Number of tail deltas applied.
    pub applied_deltas: usize,
}

/// Computes the lowercase hex SHA-256 digest of `bytes`.
#[must_use]
pub fn snapshot_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Ensures the `STRICT` staging and local cursor tables exist on `conn`.
pub fn ensure_snapshot_staging_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sys_snapshot_staging_blocks (
             snapshot_id TEXT NOT NULL,
             block_index INTEGER NOT NULL,
             payload BLOB NOT NULL,
             sha256_hex TEXT NOT NULL,
             PRIMARY KEY (snapshot_id, block_index)
         ) STRICT;
         CREATE TABLE IF NOT EXISTS sys_sync_local_cursor (
             org_id TEXT PRIMARY KEY,
             last_commit_seq INTEGER NOT NULL,
             snapshot_id TEXT NOT NULL,
             content_sha256_hex TEXT NOT NULL,
             schema_version TEXT NOT NULL
         ) STRICT;",
    )
    .map_err(|e| format!("ensure_snapshot_staging_schema failed: {e}"))
}

/// Returns the set of block indices already staged for `snapshot_id`.
pub fn staged_block_indices(
    conn: &Connection,
    snapshot_id: &str,
) -> Result<BTreeSet<usize>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT block_index FROM sys_snapshot_staging_blocks
             WHERE snapshot_id = ?1
             ORDER BY block_index ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![snapshot_id], |r| r.get::<_, i64>(0))
        .map_err(|e| e.to_string())?;
    let mut out = BTreeSet::new();
    for item in rows {
        let idx = usize::try_from(item.map_err(|e| e.to_string())?)
            .map_err(|e| format!("negative block_index in staging: {e}"))?;
        out.insert(idx);
    }
    Ok(out)
}

/// Verifies and stages a single snapshot block idempotently.
///
/// Returns `Ok(true)` if the block was newly inserted, `Ok(false)` if an identical
/// block was already staged. Fails closed without modifying staging on hash mismatch.
pub fn stage_snapshot_block(
    conn: &Connection,
    manifest: &SnapshotManifest,
    block: &SnapshotBlock,
) -> Result<bool, String> {
    if block.index >= manifest.total_blocks {
        return Err(format!(
            "block index {} out of range (total_blocks={})",
            block.index, manifest.total_blocks
        ));
    }
    let actual = snapshot_sha256_hex(&block.payload);
    if actual != block.sha256_hex {
        return Err(format!(
            "corrupted snapshot block {}: expected {}, got {}",
            block.index, block.sha256_hex, actual
        ));
    }
    let idx_i64 = i64::try_from(block.index).map_err(|e| e.to_string())?;
    let existing: Option<String> = conn
        .query_row(
            "SELECT sha256_hex FROM sys_snapshot_staging_blocks
             WHERE snapshot_id = ?1 AND block_index = ?2",
            params![manifest.snapshot_id, idx_i64],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(prev) = existing {
        if prev != actual {
            return Err(format!(
                "staged block {} hash conflict: existing {}, incoming {}",
                block.index, prev, actual
            ));
        }
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO sys_snapshot_staging_blocks (snapshot_id, block_index, payload, sha256_hex)
         VALUES (?1, ?2, ?3, ?4)",
        params![manifest.snapshot_id, idx_i64, block.payload, actual],
    )
    .map_err(|e| format!("insert staging block failed: {e}"))?;
    Ok(true)
}

/// Assembles all staged blocks, verifies the full SHA-256 hash against `manifest`,
/// and atomically applies the snapshot payload, tail deltas, FK check, and local cursor
/// inside a single `BEGIN IMMEDIATE` SQLite transaction.
pub fn apply_staged_snapshot_and_tail<F, D>(
    conn: &Connection,
    manifest: &SnapshotManifest,
    tail_deltas: &[SnapshotTailDelta],
    apply_payload: F,
    mut apply_delta: D,
) -> Result<SnapshotApplyResult, String>
where
    F: FnOnce(&Transaction<'_>, &[u8]) -> Result<(), String>,
    D: FnMut(&Transaction<'_>, &SnapshotTailDelta) -> Result<(), String>,
{
    let assembled = assemble_and_verify_blocks(conn, manifest)?;
    let assembled_sha = snapshot_sha256_hex(&assembled);

    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(|e| format!("BEGIN IMMEDIATE snapshot apply failed: {e}"))?;

    apply_payload(&tx, &assembled)?;

    let mut committed_cursor = manifest.target_cursor;
    let mut applied_deltas = 0usize;
    for delta in tail_deltas {
        if delta.seq > committed_cursor {
            apply_delta(&tx, delta)?;
            committed_cursor = delta.seq;
            applied_deltas += 1;
        }
    }

    verify_sqlite_foreign_keys(&tx)?;

    tx.execute(
        "INSERT INTO sys_sync_local_cursor (
             org_id, last_commit_seq, snapshot_id, content_sha256_hex, schema_version
         ) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (org_id) DO UPDATE SET
             last_commit_seq = excluded.last_commit_seq,
             snapshot_id = excluded.snapshot_id,
             content_sha256_hex = excluded.content_sha256_hex,
             schema_version = excluded.schema_version",
        params![
            manifest.org_id,
            committed_cursor,
            manifest.snapshot_id,
            assembled_sha,
            manifest.schema_version
        ],
    )
    .map_err(|e| format!("update sys_sync_local_cursor failed: {e}"))?;

    tx.execute(
        "DELETE FROM sys_snapshot_staging_blocks WHERE snapshot_id = ?1",
        params![manifest.snapshot_id],
    )
    .map_err(|e| format!("cleanup staging blocks failed: {e}"))?;

    tx.commit()
        .map_err(|e| format!("COMMIT snapshot apply failed: {e}"))?;

    Ok(SnapshotApplyResult {
        snapshot_id: manifest.snapshot_id.clone(),
        content_sha256_hex: assembled_sha,
        committed_cursor,
        applied_blocks: manifest.total_blocks,
        applied_deltas,
    })
}

fn assemble_and_verify_blocks(
    conn: &Connection,
    manifest: &SnapshotManifest,
) -> Result<Vec<u8>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT block_index, payload, sha256_hex
             FROM sys_snapshot_staging_blocks
             WHERE snapshot_id = ?1
             ORDER BY block_index ASC",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params![manifest.snapshot_id])
        .map_err(|e| e.to_string())?;
    let mut assembled = Vec::new();
    let mut expected_idx = 0usize;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let idx = usize::try_from(row.get::<_, i64>(0).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        if idx != expected_idx {
            return Err(format!(
                "missing snapshot block {expected_idx} (next staged is {idx})"
            ));
        }
        let payload: Vec<u8> = row.get(1).map_err(|e| e.to_string())?;
        let recorded_sha: String = row.get(2).map_err(|e| e.to_string())?;
        let actual_sha = snapshot_sha256_hex(&payload);
        if actual_sha != recorded_sha {
            return Err(format!(
                "corrupted staged block {idx}: recorded {recorded_sha}, actual {actual_sha}"
            ));
        }
        assembled.extend_from_slice(&payload);
        expected_idx += 1;
    }
    if expected_idx != manifest.total_blocks {
        return Err(format!(
            "incomplete snapshot: staged {expected_idx} of {} blocks",
            manifest.total_blocks
        ));
    }
    let full_sha = snapshot_sha256_hex(&assembled);
    if full_sha != manifest.expected_sha256_hex {
        return Err(format!(
            "snapshot hash mismatch: expected {}, got {}",
            manifest.expected_sha256_hex, full_sha
        ));
    }
    Ok(assembled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_working_db() -> Result<Connection, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE parent_item (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL
             ) STRICT;
             CREATE TABLE child_entry (
                 id TEXT PRIMARY KEY,
                 parent_id TEXT NOT NULL REFERENCES parent_item(id),
                 payload_jcs TEXT NOT NULL
             ) STRICT;",
        )
        .map_err(|e| e.to_string())?;
        ensure_snapshot_staging_schema(&conn)?;
        Ok(conn)
    }

    fn sample_blocks_and_manifest() -> (Vec<SnapshotBlock>, SnapshotManifest, Vec<SnapshotTailDelta>)
    {
        let p0 = b"{\"parent\":\"p1\",\"name\":\"Alpha\"}|".to_vec();
        let p1 = b"{\"parent\":\"p2\",\"name\":\"Beta\"}".to_vec();
        let mut full = Vec::new();
        full.extend_from_slice(&p0);
        full.extend_from_slice(&p1);
        let blocks = vec![
            SnapshotBlock {
                index: 0,
                sha256_hex: snapshot_sha256_hex(&p0),
                payload: p0,
            },
            SnapshotBlock {
                index: 1,
                sha256_hex: snapshot_sha256_hex(&p1),
                payload: p1,
            },
        ];
        let manifest = SnapshotManifest {
            org_id: "org_01J00000000000000000000001".to_owned(),
            snapshot_id: "snp_01J00000000000000000000001".to_owned(),
            expected_sha256_hex: snapshot_sha256_hex(&full),
            target_cursor: 10,
            total_blocks: blocks.len(),
            schema_version: "2026.1".to_owned(),
        };
        let deltas = vec![SnapshotTailDelta {
            seq: 11,
            entity_table: "child_entry".to_owned(),
            entity_id: "ch_1".to_owned(),
            op_kind: "UPSERT".to_owned(),
            payload_jcs: "{\"parent_id\":\"p1\",\"v\":1}".to_owned(),
        }];
        (blocks, manifest, deltas)
    }

    fn apply_sample_payload(tx: &Transaction<'_>, _payload: &[u8]) -> Result<(), String> {
        tx.execute(
            "INSERT OR REPLACE INTO parent_item (id, name) VALUES ('p1', 'Alpha'), ('p2', 'Beta')",
            [],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn apply_sample_delta(tx: &Transaction<'_>, delta: &SnapshotTailDelta) -> Result<(), String> {
        tx.execute(
            "INSERT OR REPLACE INTO child_entry (id, parent_id, payload_jcs) VALUES (?1, 'p1', ?2)",
            params![delta.entity_id, delta.payload_jcs],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    #[test]
    fn resumable_interrupted_load_matches_clean_load_hash_fk_and_cursor() -> Result<(), String> {
        let (blocks, manifest, deltas) = sample_blocks_and_manifest();

        // Clean load
        let clean = setup_working_db()?;
        for block in &blocks {
            assert!(stage_snapshot_block(&clean, &manifest, block)?);
        }
        let clean_res = apply_staged_snapshot_and_tail(
            &clean,
            &manifest,
            &deltas,
            apply_sample_payload,
            apply_sample_delta,
        )?;
        assert_eq!(clean_res.committed_cursor, 11);
        assert_eq!(clean_res.applied_deltas, 1);

        // Interrupted between blocks, resumed, then interrupted after data write before commit, then replayed
        let resumed = setup_working_db()?;
        assert!(stage_snapshot_block(&resumed, &manifest, &blocks[0])?);
        assert_eq!(
            staged_block_indices(&resumed, &manifest.snapshot_id)?,
            BTreeSet::from([0])
        );
        // Re-sending block 0 is idempotent
        assert!(!stage_snapshot_block(&resumed, &manifest, &blocks[0])?);
        assert!(stage_snapshot_block(&resumed, &manifest, &blocks[1])?);

        // Simulate failure after data write but before commit -> rollback must keep staging & working DB clean
        let failed = apply_staged_snapshot_and_tail(
            &resumed,
            &manifest,
            &deltas,
            apply_sample_payload,
            |_, _| Err("simulated crash before commit".to_owned()),
        );
        assert!(failed.is_err());
        let parent_count_after_fail: i64 = resumed
            .query_row("SELECT COUNT(*) FROM parent_item", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(parent_count_after_fail, 0);
        assert_eq!(
            staged_block_indices(&resumed, &manifest.snapshot_id)?,
            BTreeSet::from([0, 1])
        );

        // Replay succeeds and matches clean load exactly
        let replay_res = apply_staged_snapshot_and_tail(
            &resumed,
            &manifest,
            &deltas,
            apply_sample_payload,
            apply_sample_delta,
        )?;
        assert_eq!(replay_res, clean_res);
        verify_sqlite_foreign_keys(&resumed)?;
        let cur: i64 = resumed
            .query_row(
                "SELECT last_commit_seq FROM sys_sync_local_cursor WHERE org_id = ?1",
                params![manifest.org_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(cur, 11);
        Ok(())
    }

    #[test]
    fn corrupted_snapshot_never_replaces_working_db() -> Result<(), String> {
        let (blocks, mut manifest, deltas) = sample_blocks_and_manifest();
        let db = setup_working_db()?;
        db.execute(
            "INSERT INTO parent_item (id, name) VALUES ('existing', 'Original')",
            [],
        )
        .map_err(|e| e.to_string())?;
        db.execute(
            "INSERT INTO sys_sync_local_cursor (org_id, last_commit_seq, snapshot_id, content_sha256_hex, schema_version)
             VALUES (?1, 5, 'snp_old', 'abc', '2026.0')",
            params![manifest.org_id],
        )
        .map_err(|e| e.to_string())?;

        // Corrupted block rejected on stage
        let mut bad_block = blocks[0].clone();
        bad_block.payload.push(0xFF);
        assert!(stage_snapshot_block(&db, &manifest, &bad_block).is_err());

        // Valid blocks staged, but manifest expects a different full hash -> apply rejected
        for block in &blocks {
            assert!(stage_snapshot_block(&db, &manifest, block)?);
        }
        manifest.expected_sha256_hex = "0".repeat(64);
        assert!(
            apply_staged_snapshot_and_tail(
                &db,
                &manifest,
                &deltas,
                apply_sample_payload,
                apply_sample_delta,
            )
            .is_err()
        );

        let cur: i64 = db
            .query_row(
                "SELECT last_commit_seq FROM sys_sync_local_cursor WHERE org_id = ?1",
                params![manifest.org_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(cur, 5);
        let name: String = db
            .query_row(
                "SELECT name FROM parent_item WHERE id = 'existing'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(name, "Original");
        Ok(())
    }
}
