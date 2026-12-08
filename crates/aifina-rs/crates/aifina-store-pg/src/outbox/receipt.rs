use super::{CommandReceiptId, PgConnection, PgStoreError, Row, map_sqlx_error};

/// Result of PG 19 T14 `claim_cmd_receipt_pg19`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimReceiptPg19Outcome {
    /// `true` when inserted fresh; `false` on conflict (`OLD.idempotency_key IS NULL` is false).
    pub is_new: bool,
    /// Receipt ULID (`cmd_...`).
    pub cmd_receipt_id: String,
    /// Stored status (`IN_PROGRESS`, `COMMITTING`, `AMBIGUOUS`, `COMPLETED`).
    pub status: String,
    /// Stored SHA-256 hex digest.
    pub payload_sha256: String,
    /// Stored lease token.
    pub lease_token: Option<String>,
    /// Stored lease expiry (Unix epoch seconds).
    pub lease_until_epoch_secs: Option<i64>,
    /// Stored HTTP status code when completed.
    pub status_code: Option<i32>,
    /// Stored canonical JCS result JSON string when completed.
    pub result_json: Option<String>,
    /// Persisted post-commit WAL LSN watermark (`pg_lsn` text) recorded after TX2 commit.
    pub commit_wal_lsn: Option<String>,
}

/// High-level TX1 claim outcome compatible with the 9-barrier TX1/TX2 lease protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotentClaimOutcome {
    /// Fresh `IN_PROGRESS` lease acquired.
    ClaimedFresh {
        /// Receipt ID (`cmd_...`).
        cmd_receipt_id: String,
        /// Unique CAS lease token.
        lease_token: String,
    },
    /// Expired `IN_PROGRESS` lease atomically taken over with a rotated `lease_token`.
    StolenExpired {
        /// Receipt ID (`cmd_...`).
        cmd_receipt_id: String,
        /// Newly rotated CAS lease token.
        lease_token: String,
    },
    /// Receipt was already `COMPLETED` with identical fingerprint — replay stored response byte-for-byte.
    AlreadyCompleted {
        /// Receipt ID (`cmd_...`).
        cmd_receipt_id: String,
        /// Original HTTP status code.
        status_code: i32,
        /// Exact stored canonical result JSON string.
        cached_response_jcs: String,
        /// Persisted post-commit WAL LSN watermark (`pg_lsn` text), if already recorded.
        commit_wal_lsn: Option<String>,
    },
    /// Another worker holds an active non-expired lease (or ambiguous post-dispatch state).
    AlreadyInProgress,
}

/// Read-only Barrier 6 idempotency probe against PostgreSQL `public.cmd_receipt`.
///
/// Returns `Ok(None)` if no receipt exists yet, `Err(PgStoreError::IdempotencyPayloadMismatch)`
/// if the key was reused with a different `{b,m,o,p,q,r}` fingerprint, or `Ok(Some(...))`
/// with the stored receipt record.
pub async fn probe_cmd_receipt_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    payload_sha256: &str,
) -> Result<Option<ClaimReceiptPg19Outcome>, PgStoreError> {
    let row = sqlx::query(
        "SELECT id, command_type, status, payload_sha256, lease_token,
                lease_until_epoch_secs, status_code::INTEGER AS status_code, result_json, commit_wal_lsn
         FROM public.cmd_receipt
         WHERE org_id = $1 AND idempotency_key = $2",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .fetch_optional(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;

    let Some(row) = row else {
        return Ok(None);
    };
    let stored_hash: String = row.get("payload_sha256");
    if stored_hash != payload_sha256 {
        return Err(PgStoreError::IdempotencyPayloadMismatch);
    }

    Ok(Some(ClaimReceiptPg19Outcome {
        is_new: false,
        cmd_receipt_id: row.get("id"),
        status: row.get("status"),
        payload_sha256: stored_hash,
        lease_token: row.get("lease_token"),
        lease_until_epoch_secs: row.get("lease_until_epoch_secs"),
        status_code: row.get("status_code"),
        result_json: row.get("result_json"),
        commit_wal_lsn: row.get("commit_wal_lsn"),
    }))
}

/// Releases an `IN_PROGRESS` TX1 lease on pre-dispatch failure by expiring its lease window
/// immediately (`lease_until_epoch_secs = 0`) while strictly refusing to modify `COMMITTING`,
/// `AMBIGUOUS`, or `COMPLETED` receipts.
pub async fn release_cmd_receipt_lease_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    expected_lease_token: &str,
) -> Result<bool, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let res = sqlx::query(
        "UPDATE public.cmd_receipt
         SET lease_until_epoch_secs = 0, updated_at = $4
         WHERE org_id = $1
           AND idempotency_key = $2
           AND lease_token = $3
           AND status = 'IN_PROGRESS'",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .bind(expected_lease_token)
    .bind(now_ms)
    .execute(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;
    Ok(res.rows_affected() > 0)
}

/// Acquires the exclusive TX2 `COMMITTING` lock (`IN_PROGRESS -> COMMITTING`) matching
/// `expected_lease_token` before invoking external non-transactional side effects (such as
/// streaming artifact custody uploads).
pub async fn begin_commit_cmd_receipt_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    expected_lease_token: &str,
) -> Result<String, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let row = sqlx::query(
        "UPDATE public.cmd_receipt
         SET status = 'COMMITTING', updated_at = $4
         WHERE org_id = $1
           AND idempotency_key = $2
           AND lease_token = $3
           AND status = 'IN_PROGRESS'
         RETURNING id",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .bind(expected_lease_token)
    .bind(now_ms)
    .fetch_optional(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;

    let Some(r) = row else {
        return Err(PgStoreError::IdempotencyRevisionMismatch(format!(
            "TX2 begin_commit CAS failed for ({org_id}, {idempotency_key}): lease_token rotated or missing"
        )));
    };
    Ok(r.get("id"))
}

/// PG 19 native T14 (`ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE`).
///
/// Same-fingerprint conflicts return the locked row (`is_new = false`); payload hash
/// mismatches return `Err(PgStoreError::IdempotencyPayloadMismatch)` (`409`).
#[allow(clippy::too_many_arguments)]
pub async fn claim_cmd_receipt_pg19(
    conn: &mut PgConnection,
    receipt_id: &str,
    org_id: &str,
    command_type: &str,
    idempotency_key: &str,
    payload_sha256: &str,
    lease_token: &str,
    lease_until_epoch_secs: i64,
) -> Result<ClaimReceiptPg19Outcome, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let row = sqlx::query(
        "INSERT INTO public.cmd_receipt
             (id, org_id, command_type, idempotency_key, payload_sha256,
              status, lease_token, lease_until_epoch_secs, result_json, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, 'IN_PROGRESS', $6, $7, NULL, $8, $8)
         ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE
         RETURNING id, command_type, status, payload_sha256, lease_token,
                   lease_until_epoch_secs, status_code::INTEGER AS status_code, result_json, commit_wal_lsn,
                   (OLD.idempotency_key IS NULL) AS is_new;",
    )
    .bind(receipt_id)
    .bind(org_id)
    .bind(command_type)
    .bind(idempotency_key)
    .bind(payload_sha256)
    .bind(lease_token)
    .bind(lease_until_epoch_secs)
    .bind(now_ms)
    .fetch_one(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;

    let is_new: bool = row.get("is_new");
    let stored_hash: String = row.get("payload_sha256");
    if !is_new && stored_hash != payload_sha256 {
        return Err(PgStoreError::IdempotencyPayloadMismatch);
    }

    Ok(ClaimReceiptPg19Outcome {
        is_new,
        cmd_receipt_id: row.get("id"),
        status: row.get("status"),
        payload_sha256: stored_hash,
        lease_token: row.get("lease_token"),
        lease_until_epoch_secs: row.get("lease_until_epoch_secs"),
        status_code: row.get("status_code"),
        result_json: row.get("result_json"),
        commit_wal_lsn: row.get("commit_wal_lsn"),
    })
}

/// TX1 claim / expired-lease takeover using PG 19 T14 `DO SELECT FOR UPDATE` inside `conn`.
pub async fn claim_idempotency_lease_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    command_type: &str,
    idempotency_key: &str,
    payload_sha256: &str,
    now_epoch_secs: i64,
    lease_ttl_secs: i64,
) -> Result<IdempotentClaimOutcome, PgStoreError> {
    let candidate_id = CommandReceiptId::generate().to_string();
    let candidate_lease = CommandReceiptId::generate().to_string();
    let lease_until = now_epoch_secs + Ord::max(lease_ttl_secs, 1);

    let outcome = claim_cmd_receipt_pg19(
        conn,
        &candidate_id,
        org_id,
        command_type,
        idempotency_key,
        payload_sha256,
        &candidate_lease,
        lease_until,
    )
    .await?;

    if outcome.is_new {
        return Ok(IdempotentClaimOutcome::ClaimedFresh {
            cmd_receipt_id: outcome.cmd_receipt_id,
            lease_token: candidate_lease,
        });
    }

    match outcome.status.as_str() {
        "COMPLETED" => Ok(IdempotentClaimOutcome::AlreadyCompleted {
            cmd_receipt_id: outcome.cmd_receipt_id,
            status_code: outcome.status_code.unwrap_or(200),
            cached_response_jcs: outcome.result_json.unwrap_or_else(|| "{}".to_owned()),
            commit_wal_lsn: outcome.commit_wal_lsn,
        }),
        "IN_PROGRESS" => {
            let stored_until = outcome.lease_until_epoch_secs.unwrap_or(i64::MAX);
            if now_epoch_secs < stored_until {
                return Ok(IdempotentClaimOutcome::AlreadyInProgress);
            }
            let new_lease = CommandReceiptId::generate().to_string();
            let new_until = now_epoch_secs + Ord::max(lease_ttl_secs, 1);
            let now_ms = jiff::Timestamp::now().as_millisecond();
            sqlx::query(
                "UPDATE public.cmd_receipt
                 SET lease_token = $1, lease_until_epoch_secs = $2, updated_at = $5
                 WHERE org_id = $3 AND idempotency_key = $4 AND status = 'IN_PROGRESS'",
            )
            .bind(&new_lease)
            .bind(new_until)
            .bind(org_id)
            .bind(idempotency_key)
            .bind(now_ms)
            .execute(&mut *conn)
            .await
            .map_err(|e| map_sqlx_error(e, org_id))?;

            Ok(IdempotentClaimOutcome::StolenExpired {
                cmd_receipt_id: outcome.cmd_receipt_id,
                lease_token: new_lease,
            })
        }
        _ => Ok(IdempotentClaimOutcome::AlreadyInProgress),
    }
}

/// TX2 CAS verification & receipt completion on the same transaction connection.
pub async fn complete_cmd_receipt_cas_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    expected_lease_token: &str,
    status_code: i32,
    result_jcs: &str,
) -> Result<String, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let row = sqlx::query(
        "UPDATE public.cmd_receipt
         SET status = 'COMPLETED',
             status_code = $1,
             result_json = $2,
             updated_at = $6
         WHERE org_id = $3
           AND idempotency_key = $4
           AND lease_token = $5
           AND status IN ('IN_PROGRESS', 'COMMITTING')
         RETURNING id",
    )
    .bind(status_code)
    .bind(result_jcs)
    .bind(org_id)
    .bind(idempotency_key)
    .bind(expected_lease_token)
    .bind(now_ms)
    .fetch_optional(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;

    let Some(r) = row else {
        return Err(PgStoreError::IdempotencyRevisionMismatch(format!(
            "TX2 CAS failed for ({org_id}, {idempotency_key}): lease_token rotated or missing"
        )));
    };
    Ok(r.get("id"))
}

/// Persists a verified post-commit WAL LSN watermark onto an already-`COMPLETED` `cmd_receipt`
/// row (monotonic/idempotent: only populates `commit_wal_lsn` when `NULL`).
pub async fn record_cmd_receipt_wal_lsn_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    commit_wal_lsn: &str,
) -> Result<bool, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let res = sqlx::query(
        "UPDATE public.cmd_receipt
         SET commit_wal_lsn = $1, updated_at = $4
         WHERE org_id = $2
           AND idempotency_key = $3
           AND status = 'COMPLETED'
           AND commit_wal_lsn IS NULL",
    )
    .bind(commit_wal_lsn)
    .bind(org_id)
    .bind(idempotency_key)
    .bind(now_ms)
    .execute(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;
    Ok(res.rows_affected() > 0)
}

/// Transitions an `IN_PROGRESS` / `COMMITTING` claim to `AMBIGUOUS` when post-dispatch
/// processing is aborted or fails outside the TX2 rollback boundary.
pub async fn mark_cmd_receipt_ambiguous_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    expected_lease_token: &str,
) -> Result<bool, PgStoreError> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let res = sqlx::query(
        "UPDATE public.cmd_receipt
         SET status = 'AMBIGUOUS', updated_at = $4
         WHERE org_id = $1 AND idempotency_key = $2 AND lease_token = $3
           AND status IN ('IN_PROGRESS', 'COMMITTING')",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .bind(expected_lease_token)
    .bind(now_ms)
    .execute(conn)
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;
    Ok(res.rows_affected() > 0)
}
