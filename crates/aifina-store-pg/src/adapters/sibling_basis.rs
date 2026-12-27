//! Permanent basis `B` uniqueness store on PostgreSQL 19 (`C48a`, `Z288`, `Z291`).
//!
//! Ensures within a single organization `O`:
//! - Only ONE draft reservation exists per `basis_key_sha256` even across concurrent transactions
//!   and distinct transport keys (`o4`).
//! - Exact replay `(attempt_key, body_digest_sha256, snapshot_revision)` returns the existing
//!   `(document_id, cmd_receipt_id)` without creating a duplicate.
//! - Same `attempt_key` with altered `body_digest_sha256` (`34050` -> `33550`) fails with `409`
//!   without altering the stored record.
//! - Different `snapshot_revision` (`4` -> `5`) for the same basis fails with `409` preserving
//!   the original revision for author comparison.
//! - Updates/corrections require explicit F06 `expected_version` (`None` -> `422`, mismatch -> `409`).

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Row};

/// Stored basis reservation row in `sibling_draft_basis`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasisRecord {
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Permanent basis digest `B = SHA-256(JCS(basis))`.
    pub basis_key_sha256: String,
    /// External source system code.
    pub external_system: String,
    /// Source document kind (`commerce.invoice`).
    pub source_kind: String,
    /// Source document identifier.
    pub source_id: String,
    /// Target document kind (`commercial_invoice_draft`).
    pub target_kind: String,
    /// Settlement part identifier (`P3`, `P4`, ...).
    pub settlement_part_id: String,
    /// Associated deal UUIDv7.
    pub deal_uuid: String,
    /// Immutable source snapshot revision (`4`, `5`, ...).
    pub snapshot_revision: i64,
    /// Attempt key (`k4`).
    pub attempt_key: String,
    /// JCS document digest (`h4`).
    pub body_digest_sha256: String,
    /// Transport operation ID (`o4`).
    pub operation_id: String,
    /// Created draft document ID (`doc_...`).
    pub document_id: String,
    /// Command receipt ID (`rcp_...` / `cmd_...`).
    pub cmd_receipt_id: String,
    /// Optimistic concurrency document version (starts at `1`).
    pub document_version: i64,
    /// Draft status (`DRAFT`).
    pub status: String,
    /// Creation timestamp (Unix ms).
    pub created_at_utc_ms: i64,
    /// Last update timestamp (Unix ms).
    pub updated_at_utc_ms: i64,
}

/// Outcome of an atomic [`reserve_or_replay`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BasisReserveOutcome {
    /// First reservation created inside this transaction (`201`, `idempotency_replayed = false`).
    Created(BasisRecord),
    /// Exact replay matched existing `(attempt_key, body_digest_sha256, snapshot_revision)` (`idempotency_replayed = true`).
    Replayed(BasisRecord),
}

/// Input parameters for reserving a permanent basis `B`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReserveBasisInput {
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Lowercase 64-hex `SHA-256(JCS(basis))`.
    pub basis_key_sha256: String,
    /// External source system code.
    pub external_system: String,
    /// Source document kind.
    pub source_kind: String,
    /// Source document identifier.
    pub source_id: String,
    /// Target document kind.
    pub target_kind: String,
    /// Settlement part identifier.
    pub settlement_part_id: String,
    /// Deal UUIDv7.
    pub deal_uuid: String,
    /// Snapshot revision (`>= 1`).
    pub snapshot_revision: i64,
    /// Attempt key (`k4`).
    pub attempt_key: String,
    /// JCS document digest (`h4`).
    pub body_digest_sha256: String,
    /// Transport operation ID (`o4`).
    pub operation_id: String,
    /// Draft document ID (`doc_...`).
    pub document_id: String,
    /// Command receipt ID (`rcp_...` / `cmd_...`).
    pub cmd_receipt_id: String,
}

/// Applies the generated Dual-DB PG 19 DDL for `sibling_draft_basis` (strictly additive).
pub async fn ensure_schema(conn: &mut PgConnection) -> Result<(), ProblemDetails> {
    let ddl = aifina_schema_gen::sibling_basis::basis_schema(true).map_err(internal_err)?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(ddl))
        .execute(&mut *conn)
        .await
        .map_err(internal_err)?;
    Ok(())
}

/// Atomically claims basis `B` inside the caller's PostgreSQL transaction.
pub async fn reserve_or_replay(
    conn: &mut PgConnection,
    input: &ReserveBasisInput,
    now_ms: i64,
) -> Result<BasisReserveOutcome, ProblemDetails> {
    let inserted = sqlx::query(
        "INSERT INTO public.ext_sibling_draft_basis (
            org_id, basis_key_sha256, external_system, source_kind, source_id,
            target_kind, settlement_part_id, deal_uuid, snapshot_revision,
            attempt_key, body_digest_sha256, operation_id, document_id,
            cmd_receipt_id, document_version, status, created_at_utc_ms, updated_at_utc_ms
        ) VALUES (
            $1, $2, $3, $4, $5,
            $6, $7, $8, $9,
            $10, $11, $12, $13,
            $14, 1, 'DRAFT', $15, $15
        )
        ON CONFLICT (org_id, basis_key_sha256) DO NOTHING
        RETURNING org_id, basis_key_sha256, external_system, source_kind, source_id,
                  target_kind, settlement_part_id, deal_uuid, snapshot_revision,
                  attempt_key, body_digest_sha256, operation_id, document_id,
                  cmd_receipt_id, document_version, status, created_at_utc_ms, updated_at_utc_ms",
    )
    .bind(&input.org_id)
    .bind(&input.basis_key_sha256)
    .bind(&input.external_system)
    .bind(&input.source_kind)
    .bind(&input.source_id)
    .bind(&input.target_kind)
    .bind(&input.settlement_part_id)
    .bind(&input.deal_uuid)
    .bind(input.snapshot_revision)
    .bind(&input.attempt_key)
    .bind(&input.body_digest_sha256)
    .bind(&input.operation_id)
    .bind(&input.document_id)
    .bind(&input.cmd_receipt_id)
    .bind(now_ms)
    .fetch_optional(&mut *conn)
    .await
    .map_err(internal_err)?;

    if let Some(row) = inserted {
        return Ok(BasisReserveOutcome::Created(decode_row(&row)?));
    }

    let existing = find_by_basis(conn, &input.org_id, &input.basis_key_sha256)
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.sibling.basis_state_indeterminate",
                "Basis conflict detected but existing record is not visible in this organization.",
            )
            .with_status(409)
        })?;

    if existing.attempt_key == input.attempt_key
        && existing.body_digest_sha256 == input.body_digest_sha256
        && existing.snapshot_revision == input.snapshot_revision
    {
        return Ok(BasisReserveOutcome::Replayed(existing));
    }

    if existing.attempt_key == input.attempt_key
        && existing.body_digest_sha256 != input.body_digest_sha256
    {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.basis_body_conflict",
            "Same attempt key presented with a different JCS body digest; stored draft unchanged.",
        )
        .with_status(409));
    }

    if existing.snapshot_revision != input.snapshot_revision {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.basis_revision_conflict",
            "Basis is already claimed at another snapshot revision; author comparison required.",
        )
        .with_status(409));
    }

    Err(ProblemDetails::from_code(
        "aifina.sibling.basis_already_claimed",
        "Basis is already claimed by another attempt key.",
    )
    .with_status(409))
}

/// Applies an F06 version-checked correction to an existing basis row.
///
/// Missing `expected_version` fails with `422`; stale `expected_version` fails with `409`.
pub async fn update_with_expected_version(
    conn: &mut PgConnection,
    org_id: &str,
    basis_key_sha256: &str,
    expected_version: Option<i64>,
    new_body_digest_sha256: &str,
    new_snapshot_revision: i64,
    now_ms: i64,
) -> Result<BasisRecord, ProblemDetails> {
    let Some(expected) = expected_version.filter(|&v| v >= 1) else {
        return Err(ProblemDetails::from_code(
            "aifina.docs.expected_version_required",
            "F06 requires explicit positive expected_version before modifying an existing draft.",
        )
        .with_status(422));
    };

    let updated = sqlx::query(
        "UPDATE public.ext_sibling_draft_basis
            SET body_digest_sha256 = $4,
                snapshot_revision  = $5,
                document_version   = document_version + 1,
                updated_at_utc_ms  = $6
          WHERE org_id = $1
            AND basis_key_sha256 = $2
            AND document_version = $3
        RETURNING org_id, basis_key_sha256, external_system, source_kind, source_id,
                  target_kind, settlement_part_id, deal_uuid, snapshot_revision,
                  attempt_key, body_digest_sha256, operation_id, document_id,
                  cmd_receipt_id, document_version, status, created_at_utc_ms, updated_at_utc_ms",
    )
    .bind(org_id)
    .bind(basis_key_sha256)
    .bind(expected)
    .bind(new_body_digest_sha256)
    .bind(new_snapshot_revision)
    .bind(now_ms)
    .fetch_optional(&mut *conn)
    .await
    .map_err(internal_err)?;

    match updated {
        Some(row) => decode_row(&row),
        None => Err(ProblemDetails::from_code(
            "aifina.docs.version_conflict",
            "Expected version did not match current draft version; modification rejected.",
        )
        .with_status(409)),
    }
}

/// Looks up a single basis reservation inside `org_id`.
pub async fn find_by_basis(
    conn: &mut PgConnection,
    org_id: &str,
    basis_key_sha256: &str,
) -> Result<Option<BasisRecord>, ProblemDetails> {
    let row = sqlx::query(
        "SELECT org_id, basis_key_sha256, external_system, source_kind, source_id,
                target_kind, settlement_part_id, deal_uuid, snapshot_revision,
                attempt_key, body_digest_sha256, operation_id, document_id,
                cmd_receipt_id, document_version, status, created_at_utc_ms, updated_at_utc_ms
           FROM public.ext_sibling_draft_basis
          WHERE org_id = $1 AND basis_key_sha256 = $2",
    )
    .bind(org_id)
    .bind(basis_key_sha256)
    .fetch_optional(&mut *conn)
    .await
    .map_err(internal_err)?;

    row.as_ref().map(decode_row).transpose()
}

fn decode_row(row: &sqlx::postgres::PgRow) -> Result<BasisRecord, ProblemDetails> {
    Ok(BasisRecord {
        org_id: row.try_get("org_id").map_err(internal_err)?,
        basis_key_sha256: row.try_get("basis_key_sha256").map_err(internal_err)?,
        external_system: row.try_get("external_system").map_err(internal_err)?,
        source_kind: row.try_get("source_kind").map_err(internal_err)?,
        source_id: row.try_get("source_id").map_err(internal_err)?,
        target_kind: row.try_get("target_kind").map_err(internal_err)?,
        settlement_part_id: row.try_get("settlement_part_id").map_err(internal_err)?,
        deal_uuid: row.try_get("deal_uuid").map_err(internal_err)?,
        snapshot_revision: row.try_get("snapshot_revision").map_err(internal_err)?,
        attempt_key: row.try_get("attempt_key").map_err(internal_err)?,
        body_digest_sha256: row.try_get("body_digest_sha256").map_err(internal_err)?,
        operation_id: row.try_get("operation_id").map_err(internal_err)?,
        document_id: row.try_get("document_id").map_err(internal_err)?,
        cmd_receipt_id: row.try_get("cmd_receipt_id").map_err(internal_err)?,
        document_version: row.try_get("document_version").map_err(internal_err)?,
        status: row.try_get("status").map_err(internal_err)?,
        created_at_utc_ms: row.try_get("created_at_utc_ms").map_err(internal_err)?,
        updated_at_utc_ms: row.try_get("updated_at_utc_ms").map_err(internal_err)?,
    })
}

fn internal_err(err: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.store.basis_error", err.to_string()).with_status(500)
}
