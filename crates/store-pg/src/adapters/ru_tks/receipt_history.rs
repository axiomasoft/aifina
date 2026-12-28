//! PostgreSQL 19 forward migration (`0020`), WORM receipt-event persistence, discrepancy logging,
//! and RLS-scoped readers for external TKS receipt history (`J25b`).

use aifina_schema_gen::ru_tks_receipt_history_tables;
use sqlx::{AssertSqlSafe, PgConnection, PgPool, Row};

use crate::PgStoreError;

/// Advisory transaction lock serializing `0020` TKS receipt-history upgrades.
const RECEIPT_HISTORY_MIGRATION_LOCK_KEY: i64 = 7_320_040_720;

/// Applies the idempotent `J25a` forward migration (`0020_ru_tks_receipt_history.sql`) inside a
/// single transaction. Existing `ru_tks_docflow` rows are backfilled once as `UNVERIFIED_LEGACY`
/// with `schema_version = 1` and `NULL` evidence columns.
pub async fn apply_ru_tks_receipt_history_migration(pool: &PgPool) -> Result<(), PgStoreError> {
    let backend = |e: String| PgStoreError::Backend(e);
    let sql =
        ru_tks_receipt_history_tables::upgrade_sql(true).map_err(|e| backend(e.to_string()))?;
    let mut tx = pool.begin().await.map_err(|e| backend(e.to_string()))?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(RECEIPT_HISTORY_MIGRATION_LOCK_KEY)
        .execute(&mut *tx)
        .await
        .map_err(|e| backend(e.to_string()))?;
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(&mut *tx)
        .await
        .map_err(|e| backend(e.to_string()))?;
    tx.commit().await.map_err(|e| backend(e.to_string()))
}

/// Input row for appending a receipt observation to `ru_tks_receipt_event`.
#[derive(Debug, Clone)]
pub struct ReceiptEventInput<'a> {
    /// Receipt event identifier (`tkr_...`).
    pub id: &'a str,
    /// Owning organization (`org_...`).
    pub org_id: &'a str,
    /// Associated docflow (`tax_...`).
    pub docflow_id: &'a str,
    /// Linked outgoing submission (`tax_...`), or `None` for unsolicited demands.
    pub submission_id: Option<&'a str>,
    /// Linked return snapshot version (`tax_...`), e.g. R2 or R3.
    pub snapshot_id: Option<&'a str>,
    /// Recipient 4-char authority code.
    pub fns_authority_code: Option<&'a str>,
    /// Operator identifier.
    pub operator_name: &'a str,
    /// Operator docflow identifier.
    pub operator_docflow_id: &'a str,
    /// Unique external message identifier within the docflow.
    pub message_id: &'a str,
    /// Observed stage (`DELIVERED_OPERATOR`, `RECEIVED_FNS`, `CLARIFICATION_REQUESTED`, `ACCEPTED`, `REJECTED`, ...).
    pub stage: &'a str,
    /// Evidence classification (`CONFIRMED_EVIDENCE`, `UNVERIFIED_LEGACY`, `CONFLICT_HOLD`).
    pub evidence_status: &'a str,
    /// Contract schema version (`2` for confirmed/conflict, `1` for legacy).
    pub schema_version: i64,
    /// Lowercase SHA-256 hex digest of verified operator receipt evidence.
    pub evidence_sha256: Option<&'a str>,
    /// Reference to the verified operator receipt artifact.
    pub evidence_ref: Option<&'a str>,
    /// Source classification (`OPERATOR_CALLBACK`, `OPERATOR_POLL`, `LOCAL_RESERVATION`, `LEGACY_BACKFILL`).
    pub source_kind: Option<&'a str>,
    /// Optional reason code (mandatory for `REJECTED` confirmed evidence and `CONFLICT_HOLD`).
    pub reason_code: Option<&'a str>,
    /// Timestamp when the event occurred (epoch ms).
    pub occurred_at_ms: i64,
    /// Timestamp when the event was recorded locally (epoch ms).
    pub recorded_at_ms: i64,
}

/// Outcome of inserting a receipt event with message-id deduplication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptEventWriteOutcome {
    /// New receipt event persisted.
    Inserted,
    /// Identical external message already persisted (safe idempotent replay).
    DuplicateReplay {
        /// Existing event id.
        existing_id: String,
    },
    /// Same message id already exists with conflicting payload attributes.
    DuplicatePayloadDiff {
        /// Existing event id.
        existing_id: String,
    },
}

/// Input row for recording a receipt discrepancy in `ru_tks_receipt_discrepancy`.
#[derive(Debug, Clone)]
pub struct DiscrepancyInput<'a> {
    /// Discrepancy identifier (`tkd_...`).
    pub id: &'a str,
    /// Owning organization (`org_...`).
    pub org_id: &'a str,
    /// Associated docflow, if resolved inside the tenant.
    pub docflow_id: Option<&'a str>,
    /// Associated outgoing submission, if resolved inside the tenant.
    pub submission_id: Option<&'a str>,
    /// Original attempt key (e.g. Q2) preserved for authorized reconciliation.
    pub original_attempt_key: Option<&'a str>,
    /// Operator identifier.
    pub operator_name: &'a str,
    /// Operator docflow identifier.
    pub operator_docflow_id: &'a str,
    /// Incoming external message identifier.
    pub message_id: &'a str,
    /// Discrepancy classification.
    pub discrepancy_kind: &'a str,
    /// Already confirmed terminal stage, if any.
    pub existing_terminal_stage: Option<&'a str>,
    /// Incoming stage that triggered the discrepancy.
    pub incoming_stage: &'a str,
    /// Lowercase SHA-256 hex digest of incoming evidence, if present.
    pub incoming_evidence_sha256: Option<&'a str>,
    /// Human-readable sanitized discrepancy explanation.
    pub detail: &'a str,
    /// Recording timestamp (epoch ms).
    pub recorded_at_ms: i64,
}

/// Stored receipt event row projected from `ru_tks_receipt_event`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptEventRow {
    /// Event identifier.
    pub id: String,
    /// Associated docflow id.
    pub docflow_id: String,
    /// Linked submission id.
    pub submission_id: Option<String>,
    /// Linked snapshot version id.
    pub snapshot_id: Option<String>,
    /// Recipient authority code.
    pub fns_authority_code: Option<String>,
    /// External message identifier.
    pub message_id: String,
    /// Stage label.
    pub stage: String,
    /// Evidence status (`UNVERIFIED_LEGACY`, `CONFIRMED_EVIDENCE`, `CONFLICT_HOLD`).
    pub evidence_status: String,
    /// Schema version.
    pub schema_version: i64,
    /// Evidence SHA-256 hex digest.
    pub evidence_sha256: Option<String>,
    /// Evidence reference.
    pub evidence_ref: Option<String>,
    /// Reason code.
    pub reason_code: Option<String>,
    /// Event timestamp (epoch ms).
    pub occurred_at_ms: i64,
}

/// Stored discrepancy row projected from `ru_tks_receipt_discrepancy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscrepancyRow {
    /// Discrepancy id.
    pub id: String,
    /// Discrepancy kind.
    pub discrepancy_kind: String,
    /// Original attempt key.
    pub original_attempt_key: Option<String>,
    /// Existing terminal stage, if any.
    pub existing_terminal_stage: Option<String>,
    /// Incoming stage.
    pub incoming_stage: String,
    /// Incoming message id.
    pub message_id: String,
}

/// Effective docflow projection read from `ru_tks_docflow_effective_view`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveDocflowRow {
    /// Docflow id.
    pub docflow_id: String,
    /// Linked submission id.
    pub submission_id: Option<String>,
    /// Linked snapshot id.
    pub snapshot_id: Option<String>,
    /// Legacy state verbatim from `ru_tks_docflow`.
    pub raw_state: String,
    /// Terminal stage backed by `CONFIRMED_EVIDENCE`, or `None` when unverified.
    pub confirmed_terminal_stage: Option<String>,
    /// Aggregated evidence status.
    pub evidence_status: String,
    /// Count of confirmed events.
    pub confirmed_event_count: i64,
    /// Count of legacy unverified events.
    pub legacy_event_count: i64,
    /// Count of discrepancy rows.
    pub discrepancy_count: i64,
}

fn db_err(err: sqlx::Error) -> PgStoreError {
    PgStoreError::Backend(err.to_string())
}

/// Appends one receipt observation inside the caller's RLS-scoped transaction.
pub async fn record_receipt_event(
    conn: &mut PgConnection,
    input: &ReceiptEventInput<'_>,
) -> Result<ReceiptEventWriteOutcome, PgStoreError> {
    // Check message_id first so PostgreSQL BEFORE INSERT terminal-conflict guards do not mask
    // duplicate-replay or duplicate-payload-diff classification on an existing message_id.
    if let Some(outcome) = find_existing_message(conn, input).await? {
        return Ok(outcome);
    }

    let inserted: Option<String> = sqlx::query_scalar(
        "INSERT INTO public.ru_tks_receipt_event (
            id, org_id, docflow_id, submission_id, snapshot_id, fns_authority_code,
            operator_name, operator_docflow_id, message_id, stage,
            evidence_status, schema_version, evidence_sha256, evidence_ref,
            source_kind, reason_code, occurred_at_ms, recorded_at_ms
        ) VALUES (
            $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18
        )
        ON CONFLICT (org_id, operator_name, operator_docflow_id, message_id) DO NOTHING
        RETURNING id",
    )
    .bind(input.id)
    .bind(input.org_id)
    .bind(input.docflow_id)
    .bind(input.submission_id)
    .bind(input.snapshot_id)
    .bind(input.fns_authority_code)
    .bind(input.operator_name)
    .bind(input.operator_docflow_id)
    .bind(input.message_id)
    .bind(input.stage)
    .bind(input.evidence_status)
    .bind(input.schema_version)
    .bind(input.evidence_sha256)
    .bind(input.evidence_ref)
    .bind(input.source_kind)
    .bind(input.reason_code)
    .bind(input.occurred_at_ms)
    .bind(input.recorded_at_ms)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;

    if inserted.is_some() {
        return Ok(ReceiptEventWriteOutcome::Inserted);
    }

    find_existing_message(conn, input)
        .await?
        .ok_or_else(|| PgStoreError::Backend("conflict row missing after insert".into()))
}

async fn find_existing_message(
    conn: &mut PgConnection,
    input: &ReceiptEventInput<'_>,
) -> Result<Option<ReceiptEventWriteOutcome>, PgStoreError> {
    let Some(existing) = sqlx::query(
        "SELECT id, stage, evidence_status, evidence_sha256, evidence_ref, snapshot_id, fns_authority_code
           FROM public.ru_tks_receipt_event
          WHERE org_id = $1 AND operator_name = $2 AND operator_docflow_id = $3 AND message_id = $4",
    )
    .bind(input.org_id)
    .bind(input.operator_name)
    .bind(input.operator_docflow_id)
    .bind(input.message_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?
    else {
        return Ok(None);
    };

    let existing_id: String = existing.try_get("id").map_err(db_err)?;
    let same = existing.try_get::<String, _>("stage").map_err(db_err)? == input.stage
        && existing
            .try_get::<String, _>("evidence_status")
            .map_err(db_err)?
            == input.evidence_status
        && existing
            .try_get::<Option<String>, _>("evidence_sha256")
            .map_err(db_err)?
            .as_deref()
            == input.evidence_sha256
        && existing
            .try_get::<Option<String>, _>("evidence_ref")
            .map_err(db_err)?
            .as_deref()
            == input.evidence_ref
        && existing
            .try_get::<Option<String>, _>("snapshot_id")
            .map_err(db_err)?
            .as_deref()
            == input.snapshot_id
        && existing
            .try_get::<Option<String>, _>("fns_authority_code")
            .map_err(db_err)?
            .as_deref()
            == input.fns_authority_code;
    Ok(Some(if same {
        ReceiptEventWriteOutcome::DuplicateReplay { existing_id }
    } else {
        ReceiptEventWriteOutcome::DuplicatePayloadDiff { existing_id }
    }))
}

/// Inserts a discrepancy row idempotently inside the caller's RLS-scoped transaction.
/// Returns `true` when inserted and `false` when already present.
pub async fn record_discrepancy(
    conn: &mut PgConnection,
    input: &DiscrepancyInput<'_>,
) -> Result<bool, PgStoreError> {
    let inserted: Option<String> = sqlx::query_scalar(
        "INSERT INTO public.ru_tks_receipt_discrepancy (
            id, org_id, docflow_id, submission_id, original_attempt_key,
            operator_name, operator_docflow_id, message_id, discrepancy_kind,
            existing_terminal_stage, incoming_stage, incoming_evidence_sha256,
            detail, recorded_at_ms
        ) VALUES (
            $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14
        )
        ON CONFLICT (org_id, operator_name, operator_docflow_id, message_id, discrepancy_kind) DO NOTHING
        RETURNING id",
    )
    .bind(input.id)
    .bind(input.org_id)
    .bind(input.docflow_id)
    .bind(input.submission_id)
    .bind(input.original_attempt_key)
    .bind(input.operator_name)
    .bind(input.operator_docflow_id)
    .bind(input.message_id)
    .bind(input.discrepancy_kind)
    .bind(input.existing_terminal_stage)
    .bind(input.incoming_stage)
    .bind(input.incoming_evidence_sha256)
    .bind(input.detail)
    .bind(input.recorded_at_ms)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(inserted.is_some())
}

/// Lists all ordered receipt events for `(org_id, docflow_id)`.
pub async fn list_receipt_events(
    conn: &mut PgConnection,
    org_id: &str,
    docflow_id: &str,
) -> Result<Vec<ReceiptEventRow>, PgStoreError> {
    let rows = sqlx::query(
        "SELECT id, docflow_id, submission_id, snapshot_id, fns_authority_code,
                message_id, stage, evidence_status, schema_version,
                evidence_sha256, evidence_ref, reason_code, occurred_at_ms
           FROM public.ru_tks_receipt_event
          WHERE org_id = $1 AND docflow_id = $2
          ORDER BY occurred_at_ms ASC, recorded_at_ms ASC, id ASC",
    )
    .bind(org_id)
    .bind(docflow_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(ReceiptEventRow {
            id: row.try_get("id").map_err(db_err)?,
            docflow_id: row.try_get("docflow_id").map_err(db_err)?,
            submission_id: row.try_get("submission_id").map_err(db_err)?,
            snapshot_id: row.try_get("snapshot_id").map_err(db_err)?,
            fns_authority_code: row.try_get("fns_authority_code").map_err(db_err)?,
            message_id: row.try_get("message_id").map_err(db_err)?,
            stage: row.try_get("stage").map_err(db_err)?,
            evidence_status: row.try_get("evidence_status").map_err(db_err)?,
            schema_version: row.try_get("schema_version").map_err(db_err)?,
            evidence_sha256: row.try_get("evidence_sha256").map_err(db_err)?,
            evidence_ref: row.try_get("evidence_ref").map_err(db_err)?,
            reason_code: row.try_get("reason_code").map_err(db_err)?,
            occurred_at_ms: row.try_get("occurred_at_ms").map_err(db_err)?,
        });
    }
    Ok(out)
}

/// Lists all recorded discrepancies for `(org_id, docflow_id)`.
pub async fn list_discrepancies(
    conn: &mut PgConnection,
    org_id: &str,
    docflow_id: &str,
) -> Result<Vec<DiscrepancyRow>, PgStoreError> {
    let rows = sqlx::query(
        "SELECT id, discrepancy_kind, original_attempt_key, existing_terminal_stage,
                incoming_stage, message_id
           FROM public.ru_tks_receipt_discrepancy
          WHERE org_id = $1 AND docflow_id = $2
          ORDER BY recorded_at_ms ASC, id ASC",
    )
    .bind(org_id)
    .bind(docflow_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(DiscrepancyRow {
            id: row.try_get("id").map_err(db_err)?,
            discrepancy_kind: row.try_get("discrepancy_kind").map_err(db_err)?,
            original_attempt_key: row.try_get("original_attempt_key").map_err(db_err)?,
            existing_terminal_stage: row.try_get("existing_terminal_stage").map_err(db_err)?,
            incoming_stage: row.try_get("incoming_stage").map_err(db_err)?,
            message_id: row.try_get("message_id").map_err(db_err)?,
        });
    }
    Ok(out)
}

/// Loads the effective outcome projection for `(org_id, docflow_id)`.
pub async fn load_effective_docflow(
    conn: &mut PgConnection,
    org_id: &str,
    docflow_id: &str,
) -> Result<Option<EffectiveDocflowRow>, PgStoreError> {
    let row = sqlx::query(
        "SELECT docflow_id, submission_id, snapshot_id, raw_state,
                confirmed_terminal_stage, evidence_status,
                confirmed_event_count, legacy_event_count, discrepancy_count
           FROM public.ru_tks_docflow_effective_view
          WHERE org_id = $1 AND docflow_id = $2",
    )
    .bind(org_id)
    .bind(docflow_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    row.map(|r| {
        Ok(EffectiveDocflowRow {
            docflow_id: r.try_get("docflow_id").map_err(db_err)?,
            submission_id: r.try_get("submission_id").map_err(db_err)?,
            snapshot_id: r.try_get("snapshot_id").map_err(db_err)?,
            raw_state: r.try_get("raw_state").map_err(db_err)?,
            confirmed_terminal_stage: r.try_get("confirmed_terminal_stage").map_err(db_err)?,
            evidence_status: r.try_get("evidence_status").map_err(db_err)?,
            confirmed_event_count: r.try_get("confirmed_event_count").map_err(db_err)?,
            legacy_event_count: r.try_get("legacy_event_count").map_err(db_err)?,
            discrepancy_count: r.try_get("discrepancy_count").map_err(db_err)?,
        })
    })
    .transpose()
}
