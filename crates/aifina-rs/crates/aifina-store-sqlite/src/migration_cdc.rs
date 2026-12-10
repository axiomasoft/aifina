//! SQLite `STRICT` CDC capture/replay, `T07` chunked snapshot export/import (`<= 500` rows),
//! `PRAGMA foreign_key_check`, `Cloud-Offline` `409` matrix, and `sync_conflict_archive` helpers.

mod admission;
pub use admission::enable_sqlite_cdc_capture_drained;
pub use admission::promote_sqlite_local_epoch;
pub use admission::seed_sqlite_org_authority_and_epoch;
pub use admission::set_sqlite_effect_admission;
pub use admission::set_sqlite_write_fence;
mod snapshot;
pub use snapshot::SqliteSnapshotWithBoundary;
pub use snapshot::canonical_json_columns;
pub use snapshot::export_sqlite_snapshot_with_boundary;
pub use snapshot::export_sqlite_snapshot_with_sync_seq;
pub use snapshot::read_sqlite_table_bucket_rows;
pub use snapshot::read_sqlite_table_canonical_rows;

use std::collections::{BTreeSet, HashSet};

use aifina_core::ProblemDetails;
use aifina_schema_gen::{LogicalType, baseline_table_specs};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

/// Maximum CDC / export batch size (`T07 <= 500` rows).
pub const SQLITE_MIGRATION_MAX_BATCH_ROWS: usize = 500;

/// Row read from `sys_migration_cdc_log`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteCdcRecord {
    /// Monotonic SQLite `INTEGER PRIMARY KEY` sequence (0 `AUTOINCREMENT`).
    pub cdc_seq: i64,
    /// Organization ID.
    pub org_id: String,
    /// Table name.
    pub table_name: String,
    /// `'I'`, `'U'`, or `'D'`.
    pub op_kind: String,
    /// Primary key JSON object.
    pub pk_tuple_jcs: String,
    /// New row image JSON (stringified `i64`s).
    pub row_payload_jcs: Option<String>,
    /// Old row image JSON (stringified `i64`s).
    pub old_row_payload_jcs: Option<String>,
    /// Capture timestamp (UTC ms).
    pub recorded_at: i64,
}

/// Offline sync operations checked against `sync_cursor.mode` (`Material #23 §3.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineSyncOperation {
    /// Allowed in `STANDALONE` and `CLOUD_REPLICA`.
    UpsertDraft,
    /// Allowed in `STANDALONE` and `CLOUD_REPLICA`.
    DeleteDraft,
    /// Allowed in `STANDALONE` and `CLOUD_REPLICA`.
    RequestPost,
    /// Allowed in `STANDALONE` and `CLOUD_REPLICA`.
    UpsertRefRequest,
    /// Forbidden (`409`) in `CLOUD_REPLICA` (`Cloud-Offline`).
    FiscalNumbering,
    /// Forbidden (`409`) in `CLOUD_REPLICA` (`Cloud-Offline`).
    PostDocument,
    /// Forbidden (`409`) in `CLOUD_REPLICA` (`Cloud-Offline`).
    ReverseEntry,
    /// Forbidden (`409`) in `CLOUD_REPLICA` (`Cloud-Offline`).
    ClosePeriod,
}

/// Polls unapplied CDC entries `WHERE applied_at IS NULL ORDER BY cdc_seq ASC LIMIT <= 500`.
pub fn poll_sqlite_cdc_unapplied(
    conn: &Connection,
    org_id: &str,
    limit: usize,
) -> Result<Vec<SqliteCdcRecord>, String> {
    let capped = limit.clamp(1, SQLITE_MIGRATION_MAX_BATCH_ROWS) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT cdc_seq, org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
             FROM sys_migration_cdc_log
             WHERE org_id = ?1 AND applied_at IS NULL
             ORDER BY cdc_seq ASC
             LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![org_id, capped], |r| {
            Ok(SqliteCdcRecord {
                cdc_seq: r.get(0)?,
                org_id: r.get(1)?,
                table_name: r.get(2)?,
                op_kind: r.get(3)?,
                pk_tuple_jcs: r.get(4)?,
                row_payload_jcs: r.get(5)?,
                old_row_payload_jcs: r.get(6)?,
                recorded_at: r.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

/// Counts unapplied CDC rows (`applied_at IS NULL`) for `org_id`.
pub fn count_sqlite_cdc_lag(conn: &Connection, org_id: &str) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM sys_migration_cdc_log WHERE org_id = ?1 AND applied_at IS NULL",
        params![org_id],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

/// Acknowledges `cdc_seqs` on SQLite source ONLY where `applied_at IS NULL`, returning the exact
/// rows newly acknowledged so source XOR digest advances strictly once per `cdc_seq`.
pub fn ack_sqlite_cdc_batch(
    conn: &Connection,
    org_id: &str,
    cdc_seqs: &[i64],
    now_ms: i64,
) -> Result<Vec<SqliteCdcRecord>, String> {
    if cdc_seqs.is_empty() {
        return Ok(Vec::new());
    }
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let mut newly_acked = Vec::new();
    let res = (|| -> Result<(), String> {
        let mut stmt = conn
            .prepare(
                "UPDATE sys_migration_cdc_log
                 SET applied_at = ?3
                 WHERE org_id = ?1 AND cdc_seq = ?2 AND applied_at IS NULL
                 RETURNING cdc_seq, org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at",
            )
            .map_err(|e| e.to_string())?;
        for &seq in cdc_seqs {
            if let Some(rec) = stmt
                .query_row(params![org_id, seq, now_ms], |r| {
                    Ok(SqliteCdcRecord {
                        cdc_seq: r.get(0)?,
                        org_id: r.get(1)?,
                        table_name: r.get(2)?,
                        op_kind: r.get(3)?,
                        pk_tuple_jcs: r.get(4)?,
                        row_payload_jcs: r.get(5)?,
                        old_row_payload_jcs: r.get(6)?,
                        recorded_at: r.get(7)?,
                    })
                })
                .optional()
                .map_err(|e| e.to_string())?
            {
                newly_acked.push(rec);
            }
        }
        Ok(())
    })();
    match res {
        Ok(()) => {
            conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
            Ok(newly_acked)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

/// Runs `PRAGMA foreign_key_check;` on SQLite and fails closed on any referential integrity violation.
pub fn verify_sqlite_foreign_keys(conn: &Connection) -> Result<(), String> {
    let mut stmt = conn
        .prepare("PRAGMA foreign_key_check;")
        .map_err(|e| e.to_string())?;
    let violations: Vec<(String, i64, String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if !violations.is_empty() {
        return Err(format!("SQLite foreign_key_check failed: {violations:?}"));
    }
    Ok(())
}

/// Enforces the `Cloud-Offline` (`sync_cursor.mode = 'CLOUD_REPLICA'`) admissibility matrix (`Material #23 §3.1`),
/// returning `409 aifina.sync.offline_authority_required` without mutating any local registers.
pub fn assert_sqlite_sync_operation_allowed(
    conn: &Connection,
    org_id: &str,
    op: OfflineSyncOperation,
) -> Result<(), ProblemDetails> {
    let mode: Option<String> = conn
        .query_row(
            "SELECT mode FROM sync_cursor WHERE org_id = ?1",
            params![org_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("failed to read sync_cursor: {e}"),
            )
        })?;

    let active_mode = mode.as_deref().unwrap_or("READ_ONLY_FENCED");
    if active_mode == "READ_ONLY_FENCED" {
        return Err(ProblemDetails::from_code(
            "aifina.sys.fenced_reconciliation",
            "local instance is READ_ONLY_FENCED",
        ));
    }
    if active_mode == "CLOUD_REPLICA"
        && matches!(
            op,
            OfflineSyncOperation::FiscalNumbering
                | OfflineSyncOperation::PostDocument
                | OfflineSyncOperation::ReverseEntry
                | OfflineSyncOperation::ClosePeriod
        )
    {
        return Err(ProblemDetails::from_code(
            "aifina.sync.offline_authority_required",
            format!(
                "operation {op:?} requires Cloud-Online server authority (forbidden in CLOUD_REPLICA)"
            ),
        ));
    }
    Ok(())
}

/// Archives a draft conflict into `sync_conflict_archive` without LWW overwrite (`Material #23 §3.1`).
#[allow(clippy::too_many_arguments)]
pub fn archive_sync_conflict(
    conn: &Connection,
    org_id: &str,
    conflict_id: &str,
    idempotency_key: &str,
    target_entity_id: &str,
    local_draft_jcs: &str,
    server_authoritative_jcs: &str,
    forked_draft_id: Option<&str>,
    detected_at_ms: i64,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO sync_conflict_archive (
             org_id, conflict_id, idempotency_key, target_entity_id,
             local_draft_jcs, server_authoritative_jcs, forked_draft_id, resolved, detected_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8)",
        params![
            org_id,
            conflict_id,
            idempotency_key,
            target_entity_id,
            local_draft_jcs,
            server_authoritative_jcs,
            forked_draft_id,
            detected_at_ms
        ],
    )
    .map_err(|e| format!("archive_sync_conflict failed: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL;
    use aifina_schema_gen::{baseline_table_specs, compile_all_sqlite_migration};

    #[test]
    fn b2_fenced_sqlite_rejects_external_effect_intent_delete_and_b1_captures_core_org_cdc()
    -> Result<(), String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        let base_sql =
            compile_all_sqlite_migration(&baseline_table_specs()).map_err(|e| e.to_string())?;
        conn.execute_batch(&base_sql).map_err(|e| e.to_string())?;
        conn.execute_batch(SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
            .map_err(|e| e.to_string())?;

        let org = "org_01J00000000000000000000991";
        let ten = "ten_01J00000000000000000000991";
        conn.execute(
            "INSERT INTO core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
             VALUES (?1, 1000, 'Unit Org', 'ZZ', 'USD', 'LEGAL_ENTITY', ?2, 1, 'ACTIVE', '{}')",
            params![org, ten],
        )
        .map_err(|e| e.to_string())?;
        seed_sqlite_org_authority_and_epoch(&conn, org, 1, "lin_u1", "lin_u1", 1, 1000)?;
        enable_sqlite_cdc_capture_drained(&conn, org, 1100)?;

        // B1: updating core_organization.settings & period_locked_until emits CDC, while fence-only flip does not!
        conn.execute(
            "UPDATE core_organization SET settings = '{\"tax\":\"OSNO\"}', period_locked_until = 202606 WHERE id = ?1",
            params![org],
        )
        .map_err(|e| e.to_string())?;
        let cdc_org_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sys_migration_cdc_log WHERE org_id = ?1 AND table_name = 'core_organization'",
                params![org],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(
            cdc_org_cnt, 1,
            "B1: core_organization portable update must emit 1 CDC row"
        );
        let org_rows = read_sqlite_table_canonical_rows(&conn, org, "core_organization")?;
        assert_eq!(org_rows.len(), 1);
        assert_eq!(org_rows[0]["settings"], "{\"tax\":\"OSNO\"}");
        assert_eq!(org_rows[0]["period_locked_until"], "202606");
        assert!(org_rows[0].get("write_fence_state").is_none());
        assert!(org_rows[0].get("placement_epoch").is_none());

        // Seed a SENT and a DISPATCHING intent while unfenced.
        conn.execute(
            "INSERT INTO sys_external_effect_intent
             (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
             VALUES (?1, 'cmd_01J00000000000000000000901', 'idem_sent', 1, 1, 1, 'BANK', '{}', 'SENT', 1000),
                    (?1, 'cmd_01J00000000000000000000902', 'idem_disp', 2, 1, 1, 'BANK', '{}', 'DISPATCHING', 1000)",
            params![org],
        )
        .map_err(|e| e.to_string())?;

        // Fence source (write_fenced=1, effect_admission_open=0):
        // - fence-only core_organization flip must NOT emit extra CDC row!
        set_sqlite_write_fence(&conn, org, true, "DRAINING_FREEZE", Some("CUTOVER"), 1200)?;
        let cdc_org_after_fence: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sys_migration_cdc_log WHERE org_id = ?1 AND table_name = 'core_organization'",
                params![org],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(
            cdc_org_after_fence, 1,
            "fence-only write_fence_state flip must NOT emit spurious CDC rows"
        );

        // B2: deleting SENT intent MUST fail closed when write_fenced=1 and effect_admission_open=0!
        let del_both = conn.execute(
            "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000901'",
            params![org],
        );
        assert!(
            del_both.is_err(),
            "B2: deleting SENT intent with write_fenced=1 & effect_admission_open=0 MUST fail"
        );

        // Reopen write_fenced=0 while keeping effect_admission_open=0: DELETE still blocked, reconciliation UPDATE allowed!
        set_sqlite_write_fence(&conn, org, false, "ACTIVE", None, 1300)?;
        set_sqlite_effect_admission(&conn, org, false, 1301)?;
        let del_closed_adm = conn.execute(
            "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000901'",
            params![org],
        );
        assert!(
            del_closed_adm.is_err(),
            "B2: deleting SENT intent with effect_admission_open=0 MUST fail"
        );
        conn.execute(
            "UPDATE sys_external_effect_intent SET state = 'SENT_EXTERNAL_RECONCILED' WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000902'",
            params![org],
        )
        .map_err(|e| format!("DISPATCHING reconciliation update must succeed before write fence: {e}"))?;

        // Set write_fenced=1 with effect_admission_open=1: DELETE still blocked!
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 1 WHERE org_id = ?1",
            params![org],
        )
        .map_err(|e| e.to_string())?;
        let del_fenced_only = conn.execute(
            "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000901'",
            params![org],
        );
        assert!(
            del_fenced_only.is_err(),
            "B2: deleting SENT intent with write_fenced=1 MUST fail"
        );

        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sys_external_effect_intent WHERE org_id = ?1",
                params![org],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(remaining, 2, "B2: zero intents may be deleted while fenced");
        Ok(())
    }
}
