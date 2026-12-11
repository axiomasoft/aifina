//! Encrypted SQLite 3.54 (`sqlite3mc 2.7.1`) standalone pod read & TX1/TX2 idempotent write
//! helpers used by [`crate::PlacementRouter`] and [`crate::PgSemanticQuery`] during
//! `STANDALONE_TO_CLOUD` / `ONPREM_TO_CLOUD` live HTTP traffic and cutover transitions.

use std::path::PathBuf;

use aifina_core::CommandReceiptId;
use aifina_ports::OutboxEvent;
use rusqlite::{OptionalExtension, params};
use zeroize::Zeroizing;

use crate::migration::snapshot_and_cdc_sqlite::{open_sqlite_migrator, open_sqlite_migrator_ro};
use crate::outbox::{ClaimReceiptPg19Outcome, IdempotentClaimOutcome};
use crate::pool_factory::PgStoreError;

/// Summary read from a standalone SQLite pod for `GET /api/v1/org/current`.
#[derive(Debug, Clone)]
pub(crate) struct SqliteOrgReadSummary {
    pub org_found: bool,
    pub outbox_count: i64,
    pub doc_count: i64,
    pub write_fence_state: String,
}

fn map_sqlite_write_err(err: rusqlite::Error, context: &str) -> PgStoreError {
    let msg = err.to_string();
    if msg.contains("AXIOMA_PLACEMENT_FENCED") {
        PgStoreError::PlacementFenced(format!("{context}: {msg}"))
    } else if msg.contains("AXIOMA_AUTHORITY_FENCED") {
        PgStoreError::AuthorityFenced(format!("{context}: {msg}"))
    } else {
        PgStoreError::Backend(format!("{context}: {msg}"))
    }
}

fn clone_dek(dek: Option<&Zeroizing<[u8; 32]>>) -> Option<Zeroizing<[u8; 32]>> {
    dek.map(|k| Zeroizing::new(**k))
}

/// Executes a lock-free read-only WAL query against an encrypted/plaintext SQLite standalone pod.
pub(crate) async fn read_sqlite_org_summary(
    db_path: PathBuf,
    dek: Option<Zeroizing<[u8; 32]>>,
    org_id: String,
) -> Result<SqliteOrgReadSummary, PgStoreError> {
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator_ro(&db_path, dek.as_ref())?;
        let (fence_opt, outbox_count, doc_count): (Option<String>, i64, i64) = conn
            .query_row(
                "SELECT (SELECT write_fence_state FROM core_organization WHERE id = ?1),
                        (SELECT count(*) FROM sys_outbox WHERE org_id = ?1),
                        (SELECT count(*) FROM doc_document WHERE org_id = ?1)",
                [&org_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| PgStoreError::Backend(format!("sqlite read organization summary: {e}")))?;
        Ok(SqliteOrgReadSummary {
            org_found: fence_opt.is_some(),
            outbox_count,
            doc_count,
            write_fence_state: fence_opt.unwrap_or_default(),
        })
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite read join error: {e}")))?
}

/// Barrier 6 read-only `cmd_receipt` probe on a standalone SQLite pod.
pub(crate) async fn probe_sqlite_cmd_receipt(
    db_path: PathBuf,
    dek: Option<Zeroizing<[u8; 32]>>,
    org_id: String,
    idempotency_key: String,
    payload_sha256: String,
) -> Result<Option<ClaimReceiptPg19Outcome>, PgStoreError> {
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator_ro(&db_path, dek.as_ref())?;
        let row = conn
            .query_row(
                "SELECT id, status, payload_sha256, lease_token, lease_until_epoch_secs,
                        status_code, result_json, commit_wal_lsn
                 FROM cmd_receipt
                 WHERE org_id = ?1 AND idempotency_key = ?2",
                params![&org_id, &idempotency_key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<String>>(7)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| PgStoreError::Backend(format!("sqlite probe cmd_receipt: {e}")))?;

        let Some((
            id,
            status,
            stored_hash,
            lease_token,
            lease_until,
            status_code,
            result_json,
            lsn,
        )) = row
        else {
            return Ok(None);
        };
        if stored_hash != payload_sha256 {
            return Err(PgStoreError::IdempotencyPayloadMismatch);
        }
        Ok(Some(ClaimReceiptPg19Outcome {
            is_new: false,
            cmd_receipt_id: id,
            status,
            payload_sha256: stored_hash,
            lease_token,
            lease_until_epoch_secs: lease_until,
            status_code: status_code.and_then(|v| i32::try_from(v).ok()),
            result_json,
            commit_wal_lsn: lsn,
        }))
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite probe join error: {e}")))?
}

/// Barrier 8 TX1 `cmd_receipt` lease claim on a standalone SQLite pod (enforces SQLite's native
/// `trg_cmd_receipt_write_admission_*` triggers and maps `AXIOMA_PLACEMENT_FENCED` to `PlacementFenced`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn claim_sqlite_cmd_receipt_tx1(
    db_path: PathBuf,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: String,
    command_type: String,
    idempotency_key: String,
    payload_sha256: String,
    now_epoch_secs: i64,
    lease_ttl_secs: i64,
) -> Result<IdempotentClaimOutcome, PgStoreError> {
    let dek_c = clone_dek(dek);
    tokio::task::spawn_blocking(move || {
        let guarded = open_sqlite_migrator(&db_path, dek_c.as_ref())?;
        let conn = &guarded.conn;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|e| map_sqlite_write_err(e, "sqlite tx1 begin"))?;
        let res = (|| -> Result<IdempotentClaimOutcome, PgStoreError> {
            let existing = conn
                .query_row(
                    "SELECT id, status, payload_sha256, lease_until_epoch_secs, status_code, result_json, commit_wal_lsn
                     FROM cmd_receipt
                     WHERE org_id = ?1 AND idempotency_key = ?2",
                    params![&org_id, &idempotency_key],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, Option<i64>>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| map_sqlite_write_err(e, "sqlite tx1 lookup"))?;

            let now_ms = jiff::Timestamp::now().as_millisecond();
            let lease_until = now_epoch_secs + Ord::max(lease_ttl_secs, 1);

            let Some((id, status, stored_hash, stored_until, status_code, result_json, lsn)) =
                existing
            else {
                let cmd_receipt_id = CommandReceiptId::generate().to_string();
                let lease_token = CommandReceiptId::generate().to_string();
                conn.execute(
                    "INSERT INTO cmd_receipt
                         (id, org_id, created_at, command_type, idempotency_key, payload_sha256,
                          status, lease_token, lease_until_epoch_secs, result_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'IN_PROGRESS', ?7, ?8, NULL, ?3)",
                    params![
                        &cmd_receipt_id,
                        &org_id,
                        now_ms,
                        &command_type,
                        &idempotency_key,
                        &payload_sha256,
                        &lease_token,
                        lease_until
                    ],
                )
                .map_err(|e| map_sqlite_write_err(e, "sqlite tx1 insert cmd_receipt"))?;
                return Ok(IdempotentClaimOutcome::ClaimedFresh {
                    cmd_receipt_id,
                    lease_token,
                });
            };

            if stored_hash != payload_sha256 {
                return Err(PgStoreError::IdempotencyPayloadMismatch);
            }

            match status.as_str() {
                "COMPLETED" => Ok(IdempotentClaimOutcome::AlreadyCompleted {
                    cmd_receipt_id: id,
                    status_code: status_code
                        .and_then(|v| i32::try_from(v).ok())
                        .unwrap_or(200),
                    cached_response_jcs: result_json.unwrap_or_else(|| "{}".to_owned()),
                    commit_wal_lsn: lsn,
                }),
                "IN_PROGRESS" => {
                    if now_epoch_secs < stored_until.unwrap_or(i64::MAX) {
                        return Ok(IdempotentClaimOutcome::AlreadyInProgress);
                    }
                    let new_lease = CommandReceiptId::generate().to_string();
                    conn.execute(
                        "UPDATE cmd_receipt
                         SET lease_token = ?1, lease_until_epoch_secs = ?2, updated_at = ?3
                         WHERE org_id = ?4 AND idempotency_key = ?5 AND status = 'IN_PROGRESS'",
                        params![&new_lease, lease_until, now_ms, &org_id, &idempotency_key],
                    )
                    .map_err(|e| map_sqlite_write_err(e, "sqlite tx1 steal lease"))?;
                    Ok(IdempotentClaimOutcome::StolenExpired {
                        cmd_receipt_id: id,
                        lease_token: new_lease,
                    })
                }
                _ => Ok(IdempotentClaimOutcome::AlreadyInProgress),
            }
        })();

        match res {
            Ok(outcome) => {
                conn.execute_batch("COMMIT;")
                    .map_err(|e| map_sqlite_write_err(e, "sqlite tx1 commit"))?;
                Ok(outcome)
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                Err(e)
            }
        }
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite tx1 join error: {e}")))?
}

/// Barrier 9 atomic TX2 co-commit (`sys_outbox` + `cmd_receipt` `lease_token` CAS) on a standalone
/// SQLite pod (enforces native SQLite write-admission triggers and CDC capture).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn complete_sqlite_atomic_write_tx2(
    db_path: PathBuf,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: String,
    idempotency_key: String,
    lease_token: String,
    status_code: i32,
    result_jcs: String,
    event: OutboxEvent,
    ctx: aifina_core::TenantCtx,
) -> Result<String, PgStoreError> {
    use aifina_store_sqlite::adapters::hitl;
    let action = (event.topic == hitl::COMMAND)
        .then(hitl::Action::current)
        .transpose()
        .map_err(PgStoreError::Metadata)?;
    let dek_c = clone_dek(dek);
    tokio::task::spawn_blocking(move || {
        let guarded = open_sqlite_migrator(&db_path, dek_c.as_ref())?;
        let conn = &guarded.conn;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|e| map_sqlite_write_err(e, "sqlite tx2 begin"))?;
        let res = (|| -> Result<String, PgStoreError> {
            let now_ms = jiff::Timestamp::now().as_millisecond();
            if let Some(action)=&action{hitl::sqlite(conn,&ctx,action,&idempotency_key,now_ms).map_err(PgStoreError::Metadata)?;}
            conn.execute(
                "INSERT INTO sys_outbox
                     (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms, tx_xid)
                 VALUES (?1, ?2, ?3, ?4, 'PENDING', ?5, ?6, '0')",
                params![
                    event.event_id.as_str(),
                    &org_id,
                    &event.topic,
                    &event.payload_jcs,
                    event.occurred_at_utc_ms,
                    now_ms
                ],
            )
            .map_err(|e| map_sqlite_write_err(e, "sqlite tx2 insert sys_outbox"))?;

            let receipt_id: Option<String> = conn
                .query_row(
                    "UPDATE cmd_receipt
                     SET status = 'COMPLETED',
                         status_code = ?4,
                         result_json = ?5,
                         updated_at = ?6
                     WHERE org_id = ?1
                       AND idempotency_key = ?2
                       AND lease_token = ?3
                       AND status IN ('IN_PROGRESS', 'COMMITTING') AND (?7=0 OR lease_until_epoch_secs>?8)
                     RETURNING id",
                    params![
                        &org_id,
                        &idempotency_key,
                        &lease_token,
                        i64::from(status_code),
                        &result_jcs,
                        now_ms, action.is_some(),now_ms/1000
                    ],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| map_sqlite_write_err(e, "sqlite tx2 complete cmd_receipt"))?;

            receipt_id.ok_or_else(|| {
                PgStoreError::IdempotencyRevisionMismatch(format!(
                    "SQLite TX2 CAS failed for ({org_id}, {idempotency_key}): lease_token rotated or missing"
                ))
            })
        })();

        match res {
            Ok(id) => {
                conn.execute_batch("COMMIT;")
                    .map_err(|e| map_sqlite_write_err(e, "sqlite tx2 commit"))?;
                Ok(id)
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                Err(e)
            }
        }
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite tx2 join error: {e}")))?
}

/// Releases an `IN_PROGRESS` TX1 lease on a standalone SQLite pod.
pub(crate) async fn release_sqlite_cmd_receipt_lease(
    db_path: PathBuf,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: String,
    idempotency_key: String,
    lease_token: String,
) -> Result<bool, PgStoreError> {
    let dek_c = clone_dek(dek);
    tokio::task::spawn_blocking(move || {
        let guarded = open_sqlite_migrator(&db_path, dek_c.as_ref())?;
        let now_ms = jiff::Timestamp::now().as_millisecond();
        let rows = guarded
            .conn
            .execute(
                "UPDATE cmd_receipt
                 SET lease_until_epoch_secs = 0, updated_at = ?4
                 WHERE org_id = ?1 AND idempotency_key = ?2 AND lease_token = ?3 AND status = 'IN_PROGRESS'",
                params![&org_id, &idempotency_key, &lease_token, now_ms],
            )
            .map_err(|e| map_sqlite_write_err(e, "sqlite release lease"))?;
        Ok(rows > 0)
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite release join error: {e}")))?
}
