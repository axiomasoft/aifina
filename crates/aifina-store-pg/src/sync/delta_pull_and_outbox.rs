//! Accounting-safe Offline Sync core (`<= 400 LOC`): per-tenant `sys_tenant_sync_seq`,
//! `(server_commit_seq, id)` Delta-Pull `LIMIT 500`, PG 19 T14 Outbox Push + Conflict
//! Detection, and `Cloud-Offline` `409` matrix.

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_store_sqlite::migration_cdc::OfflineSyncOperation;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Row};

use crate::outbox::{
    IdempotentClaimOutcome, claim_idempotency_lease_pg19, complete_cmd_receipt_cas_pg19,
};
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantTx, map_sqlx_error};

/// Maximum Delta-Pull page size (`Material #23 §2.2`).
pub const DELTA_PULL_MAX_LIMIT: i64 = 500;

/// Composite keyset pagination cursor `(server_commit_seq, last_entity_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullCursor {
    /// Last applied `server_commit_seq`.
    pub server_commit_seq: i64,
    /// Last applied entity ID (`PrefixedUlid`).
    pub last_entity_id: String,
}

/// Single entity change returned by Delta-Pull.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeltaItem {
    /// Monotonic per-tenant commit sequence.
    pub server_commit_seq: i64,
    /// Source table name.
    pub entity_table: String,
    /// Entity `PrefixedUlid`.
    pub id: String,
    /// `'UPSERT' | 'SUPERSEDE' | 'TOMBSTONE_DRAFT' | 'POSTED_SEAL'`.
    pub op_kind: String,
    /// Monotonic entity row version.
    pub row_version: i64,
    /// Canonical JCS entity payload.
    pub payload_jcs: String,
}

/// Paginated Delta-Pull response page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeltaPage {
    /// Ordered delta items.
    pub items: Vec<DeltaItem>,
    /// Next composite cursor.
    pub next_cursor: PullCursor,
    /// Whether additional rows exist after this page.
    pub has_more: bool,
}

/// Changelog entry staged during a `TenantTx` before the final `sys_tenant_sync_seq` bump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncChangelogDraft {
    /// Target entity table name.
    pub entity_table: String,
    /// Entity `PrefixedUlid`.
    pub id: String,
    /// `'UPSERT' | 'SUPERSEDE' | 'TOMBSTONE_DRAFT' | 'POSTED_SEAL'`.
    pub op_kind: String,
    /// Monotonic row version (`>= 1`).
    pub row_version: i64,
    /// Canonical JCS entity payload.
    pub payload_jcs: String,
}

/// Outbox command pushed from offline client through PG 19 T14.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineOutboxPushItem {
    /// Client-generated idempotency key.
    pub idempotency_key: String,
    /// Command type (`UPSERT_DRAFT`, `DELETE_DRAFT`, `REQUEST_POST`, `UPSERT_REF_REQUEST`).
    pub command_type: String,
    /// Target entity `PrefixedUlid`.
    pub target_entity_id: String,
    /// Target entity table.
    pub entity_table: String,
    /// Client expected optimistic lock version (`None` for fresh insert).
    pub expected_lock_version: Option<i64>,
    /// Canonical JCS payload string.
    pub command_payload_jcs: String,
    /// SHA-256 hex digest of command payload.
    pub payload_sha256: String,
}

/// Result of [`push_outbox_t14_idempotent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflinePushOutcome {
    /// Stored or newly issued `cmd_receipt` ID.
    pub cmd_receipt_id: String,
    /// HTTP status code stored in `cmd_receipt`.
    pub status_code: i32,
    /// Canonical JCS response body (identical across T14 replays).
    pub response_jcs: String,
    /// Assigned per-tenant commit sequence (present on fresh commit).
    pub server_commit_seq: Option<i64>,
    /// `true` when replayed from an already-`COMPLETED` PG 19 T14 receipt.
    pub replayed: bool,
}

/// Atomically bumps `public.sys_tenant_sync_seq` as the final step of `TenantTx` right before `COMMIT`.
pub async fn bump_tenant_sync_seq(
    conn: &mut PgConnection,
    org_id: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq) VALUES ($1, 1) \
         ON CONFLICT (org_id) DO UPDATE \
         SET last_commit_seq = public.sys_tenant_sync_seq.last_commit_seq + 1 \
         RETURNING last_commit_seq",
    )
    .bind(org_id)
    .fetch_one(conn)
    .await
}

/// Upserts one entity row into `public.sync_entity_changelog` bound to `server_commit_seq`.
#[allow(clippy::too_many_arguments)]
pub async fn append_sync_changelog(
    conn: &mut PgConnection,
    org_id: &str,
    entity_table: &str,
    id: &str,
    server_commit_seq: i64,
    op_kind: &str,
    row_version: i64,
    payload_jcs: &str,
    updated_at_ms: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.sync_entity_changelog
             (org_id, entity_table, id, server_commit_seq, op_kind, row_version, payload_jcs, updated_at_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (org_id, id) DO UPDATE SET
             entity_table      = EXCLUDED.entity_table,
             server_commit_seq = EXCLUDED.server_commit_seq,
             op_kind           = EXCLUDED.op_kind,
             row_version       = EXCLUDED.row_version,
             payload_jcs       = EXCLUDED.payload_jcs,
             updated_at_ms     = EXCLUDED.updated_at_ms",
    )
    .bind(org_id)
    .bind(entity_table)
    .bind(id)
    .bind(server_commit_seq)
    .bind(op_kind)
    .bind(row_version)
    .bind(payload_jcs)
    .bind(updated_at_ms)
    .execute(conn)
    .await?;
    Ok(())
}

/// Finalizes a `TenantTx` by bumping `sys_tenant_sync_seq` as the last step before `COMMIT`,
/// writing all `changes` into `sync_entity_changelog`, and committing atomically.
pub async fn commit_tenant_tx_with_sync_seq(
    mut tx: TenantTx<'_>,
    changes: &[SyncChangelogDraft],
    updated_at_ms: i64,
) -> Result<i64, PgStoreError> {
    let org_id = tx.org_id().to_owned();
    let seq = bump_tenant_sync_seq(tx.conn(), &org_id)
        .await
        .map_err(|e| map_sqlx_error(e, &org_id))?;
    for c in changes {
        append_sync_changelog(
            tx.conn(),
            &org_id,
            &c.entity_table,
            &c.id,
            seq,
            &c.op_kind,
            c.row_version,
            &c.payload_jcs,
            updated_at_ms,
        )
        .await
        .map_err(|e| map_sqlx_error(e, &org_id))?;
    }
    tx.commit().await?;
    Ok(seq)
}

/// Monotonic Delta-Pull paged strictly by `(server_commit_seq, id)`, `LIMIT <= 500`.
pub async fn pull_tenant_deltas(
    conn: &mut PgConnection,
    org_id: &str,
    cursor: &PullCursor,
    limit: i64,
) -> Result<DeltaPage, sqlx::Error> {
    let capped = limit.clamp(1, DELTA_PULL_MAX_LIMIT);
    let rows = sqlx::query(
        "SELECT server_commit_seq, entity_table, id, op_kind, row_version, payload_jcs
         FROM public.sync_entity_changelog
         WHERE org_id = $1
           AND (server_commit_seq, id) > ($2, $3)
         ORDER BY server_commit_seq ASC, id ASC
         LIMIT $4",
    )
    .bind(org_id)
    .bind(cursor.server_commit_seq)
    .bind(&cursor.last_entity_id)
    .bind(capped + 1)
    .fetch_all(conn)
    .await?;

    let has_more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > capped;
    let take_n = usize::try_from(capped).unwrap_or(500);
    let mut items = Vec::with_capacity(take_n);
    for r in rows.into_iter().take(take_n) {
        items.push(DeltaItem {
            server_commit_seq: r.get("server_commit_seq"),
            entity_table: r.get("entity_table"),
            id: r.get("id"),
            op_kind: r.get("op_kind"),
            row_version: r.get("row_version"),
            payload_jcs: r.get("payload_jcs"),
        });
    }
    let next_cursor = items.last().map_or_else(
        || cursor.clone(),
        |last| PullCursor {
            server_commit_seq: last.server_commit_seq,
            last_entity_id: last.id.clone(),
        },
    );
    Ok(DeltaPage {
        items,
        next_cursor,
        has_more,
    })
}

/// Server-side authoritative allowlist of offline outbox command types admissible on `POST /api/v1/sync/push`.
/// Rejects authoritative/fiscal/posting/closing commands with `409 aifina.sync.offline_authority_required`
/// regardless of any client-supplied `syncMode` or `operation` fields.
pub fn assert_offline_push_command_admissible(command_type: &str) -> Result<(), ProblemDetails> {
    match command_type {
        "UPSERT_DRAFT" | "DELETE_DRAFT" | "REQUEST_POST" | "UPSERT_REF_REQUEST" => Ok(()),
        other => Err(ProblemDetails::from_code(
            "aifina.sync.offline_authority_required",
            format!(
                "offline outbox command_type `{other}` requires online server authority and is forbidden via sync push"
            ),
        )),
    }
}

/// Pushes an offline outbox command via PG 19 T14 (`ON CONFLICT DO SELECT FOR UPDATE`),
/// returning completed receipts verbatim on TCP RST replay, serializing concurrent same-entity
/// writers via per-entity advisory lock + `FOR UPDATE`, and rejecting stale versions with
/// `409 aifina.sync.version_conflict` (`0` LWW overwrites).
pub async fn push_outbox_t14_idempotent(
    mut tx: TenantTx<'_>,
    item: &OfflineOutboxPushItem,
    now_secs: i64,
    now_ms: i64,
) -> Result<OfflinePushOutcome, ProblemDetails> {
    assert_offline_push_command_admissible(&item.command_type)?;
    let org_id = tx.org_id().to_owned();
    let lease_tok = match claim_idempotency_lease_pg19(
        tx.conn(),
        &org_id,
        &item.command_type,
        &item.idempotency_key,
        &item.payload_sha256,
        now_secs,
        30,
    )
    .await
    .map_err(|e| e.to_problem_details())?
    {
        IdempotentClaimOutcome::AlreadyCompleted {
            cmd_receipt_id,
            status_code,
            cached_response_jcs,
            commit_wal_lsn: _,
        } => {
            tx.commit().await.map_err(|e| e.to_problem_details())?;
            return Ok(OfflinePushOutcome {
                cmd_receipt_id,
                status_code,
                response_jcs: cached_response_jcs,
                server_commit_seq: None,
                replayed: true,
            });
        }
        IdempotentClaimOutcome::AlreadyInProgress => {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.command_in_progress",
                "idempotent offline push command already in flight",
            ));
        }
        IdempotentClaimOutcome::ClaimedFresh { lease_token, .. }
        | IdempotentClaimOutcome::StolenExpired { lease_token, .. } => lease_token,
    };

    // Major 5 root invariant: serialize concurrent transactions targeting the same (org_id, entity_id)
    // BEFORE reading row_version (covering BOTH concurrent updates AND concurrent fresh inserts!).
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('sync_entity:' || $1 || ':' || $2, 0))",
    )
    .bind(&org_id)
    .bind(&item.target_entity_id)
    .execute(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, &org_id).to_problem_details())?;

    let existing = sqlx::query(
        "SELECT row_version, payload_jcs
         FROM public.sync_entity_changelog
         WHERE org_id = $1 AND id = $2
         FOR UPDATE",
    )
    .bind(&org_id)
    .bind(&item.target_entity_id)
    .fetch_optional(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, &org_id).to_problem_details())?;

    let next_ver = match (existing, item.expected_lock_version) {
        (Some(row), exp) => {
            let cur_ver: i64 = row.get("row_version");
            let server_jcs: String = row.get("payload_jcs");
            if exp != Some(cur_ver) {
                return Err(ProblemDetails::from_code(
                    "aifina.sync.version_conflict",
                    format!(
                        "expected lock version {exp:?} != server {cur_ver}; server={server_jcs}"
                    ),
                ));
            }
            cur_ver.saturating_add(1)
        }
        (None, Some(v)) if v > 0 => {
            return Err(ProblemDetails::from_code(
                "aifina.sync.version_conflict",
                format!(
                    "expected version {v} for absent entity `{}`",
                    item.target_entity_id
                ),
            ));
        }
        (None, _) => 1,
    };

    let op_kind = if item.command_type == "DELETE_DRAFT" {
        "TOMBSTONE_DRAFT"
    } else {
        "UPSERT"
    };
    let seq = bump_tenant_sync_seq(tx.conn(), &org_id)
        .await
        .map_err(|e| map_sqlx_error(e, &org_id).to_problem_details())?;
    append_sync_changelog(
        tx.conn(),
        &org_id,
        &item.entity_table,
        &item.target_entity_id,
        seq,
        op_kind,
        next_ver,
        &item.command_payload_jcs,
        now_ms,
    )
    .await
    .map_err(|e| map_sqlx_error(e, &org_id).to_problem_details())?;

    let resp_val = serde_json::json!({
        "entityId": item.target_entity_id,
        "rowVersion": next_ver.to_string(),
        "serverCommitSeq": seq.to_string(),
    });
    let resp_jcs = canonicalize_jcs_string(&resp_val).map_err(|e| {
        ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
    })?;
    let receipt_id = complete_cmd_receipt_cas_pg19(
        tx.conn(),
        &org_id,
        &item.idempotency_key,
        &lease_tok,
        200,
        &resp_jcs,
    )
    .await
    .map_err(|e| e.to_problem_details())?;
    tx.commit().await.map_err(|e| e.to_problem_details())?;

    Ok(OfflinePushOutcome {
        cmd_receipt_id: receipt_id,
        status_code: 200,
        response_jcs: resp_jcs,
        server_commit_seq: Some(seq),
        replayed: false,
    })
}

/// Validates `Cloud-Offline` (`CLOUD_REPLICA`) operation admissibility (`409` for fiscal/post/reverse/close).
pub fn assert_cloud_offline_allowed(
    sync_mode: &str,
    op: OfflineSyncOperation,
) -> Result<(), ProblemDetails> {
    if sync_mode == "CLOUD_REPLICA"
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
            format!("operation {op:?} blocked in CLOUD_REPLICA mode without server authority"),
        ));
    }
    Ok(())
}
