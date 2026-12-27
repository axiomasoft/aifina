//! PostgreSQL 19 consistent snapshot boundary `H` and predecessor-linked change feed
//! for deal settlement projections (`C61b`, `deal_settlement_projection_v1`).
//!
//! Strictly separated from legacy `export_cursors` / `account_62_receivables` streams.
//! Detects gaps, body conflicts, retention expiry vs history loss, assignment changes,
//! and restore generation mismatches without arithmetic on IDs or `r11`/`r12`/`r13` labels.

use aifina_bridges::sibling::settlement_v2::{
    CurrencyTotalV2, InvoiceRowV2, compute_totals_by_currency, format_utc_rfc3339,
};
use aifina_core::{CurrencyCode, DocumentId, OrgId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, PgConnection, PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};

use super::deal_reads::{DealReadParams, read_deal_snapshot_v2};
use super::{db_err, pg_err};

/// Dedicated projection stream code (never `account_62_receivables`).
pub const SUBSCRIPTION_STREAM_CODE: &str = "deal_settlement_projection_v1";
/// Contract major version string.
pub const SUBSCRIPTION_CONTRACT_VERSION: &str = "1";
/// Schema minor version string.
pub const SUBSCRIPTION_SCHEMA_VERSION: &str = "1.0";
/// Maximum number of events returned per change page.
pub const MAX_CHANGE_PAGE_LIMIT: u32 = 50;

const SUBSCRIPTION_DDL: &str = "
CREATE TABLE IF NOT EXISTS public.deal_settlement_subscription (
    org_id                      TEXT COLLATE \"C\" NOT NULL,
    subscription_id             TEXT COLLATE \"C\" NOT NULL,
    stream_code                 TEXT COLLATE \"C\" NOT NULL
        CHECK (stream_code = 'deal_settlement_projection_v1'),
    subscription_version        BIGINT NOT NULL DEFAULT 1 CHECK (subscription_version >= 1),
    external_system             TEXT COLLATE \"C\" NOT NULL,
    deal_uuid                   TEXT COLLATE \"C\" NOT NULL,
    role_id                     TEXT COLLATE \"C\" NOT NULL,
    direction_scope             TEXT COLLATE \"C\" NOT NULL,
    active                      BOOLEAN NOT NULL DEFAULT TRUE,
    policy_epoch                BIGINT NOT NULL CHECK (policy_epoch >= 1),
    permission_version          BIGINT NOT NULL CHECK (permission_version >= 1),
    mapping_version             BIGINT NOT NULL CHECK (mapping_version >= 1),
    assignment_epoch            BIGINT NOT NULL CHECK (assignment_epoch >= 1),
    min_reader_version          TEXT COLLATE \"C\" NOT NULL DEFAULT '1.0',
    retention_floor_seq         BIGINT NOT NULL DEFAULT 0 CHECK (retention_floor_seq >= 0),
    history_lost_below_seq      BIGINT NOT NULL DEFAULT 0 CHECK (history_lost_below_seq >= 0),
    origin_lineage_id           TEXT COLLATE \"C\" NOT NULL,
    lineage_id                  TEXT COLLATE \"C\" NOT NULL,
    db_writer_epoch             BIGINT NOT NULL DEFAULT 1 CHECK (db_writer_epoch >= 1),
    consumer_restore_generation BIGINT NOT NULL DEFAULT 1 CHECK (consumer_restore_generation >= 1),
    revoked_reason              TEXT COLLATE \"C\",
    updated_at_ms               BIGINT NOT NULL,
    PRIMARY KEY (org_id, subscription_id)
);

CREATE TABLE IF NOT EXISTS public.deal_settlement_change_log (
    org_id             TEXT COLLATE \"C\" NOT NULL,
    subscription_id    TEXT COLLATE \"C\" NOT NULL,
    commit_seq         BIGINT GENERATED ALWAYS AS IDENTITY,
    event_id           TEXT COLLATE \"C\" NOT NULL,
    prev_event_id      TEXT COLLATE \"C\",
    op_kind            TEXT COLLATE \"C\" NOT NULL
        CHECK (op_kind IN ('UPSERT', 'DELETE', 'TOMBSTONE_ACCESS_REVOKED', 'RESET_REQUIRED')),
    row_key            TEXT COLLATE \"C\" NOT NULL,
    deal_uuid          TEXT COLLATE \"C\" NOT NULL,
    invoice_id         TEXT COLLATE \"C\" NOT NULL,
    currency           TEXT COLLATE \"C\" NOT NULL,
    settlement_version TEXT COLLATE \"C\" NOT NULL,
    body_digest        TEXT COLLATE \"C\" NOT NULL CHECK (body_digest ~ '^sha256:[0-9a-f]{64}$'),
    payload_json       JSONB,
    batch_id           TEXT COLLATE \"C\",
    recorded_at_ms     BIGINT NOT NULL,
    PRIMARY KEY (org_id, subscription_id, commit_seq),
    UNIQUE (org_id, subscription_id, event_id),
    CHECK (
        (op_kind IN ('DELETE', 'TOMBSTONE_ACCESS_REVOKED') AND payload_json IS NULL)
        OR (op_kind = 'UPSERT' AND payload_json IS NOT NULL)
        OR op_kind = 'RESET_REQUIRED'
    )
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_deal_settlement_change_batch
    ON public.deal_settlement_change_log (org_id, subscription_id, batch_id, invoice_id)
    WHERE batch_id IS NOT NULL;
";

/// Installs the dedicated `deal_settlement_subscription` and `deal_settlement_change_log` tables.
pub async fn apply_subscription_migration(conn: &mut PgConnection) -> Result<(), ProblemDetails> {
    for stmt in SUBSCRIPTION_DDL.split(';') {
        let trimmed = stmt.trim();
        if !trimmed.is_empty() {
            sqlx::query(trimmed)
                .execute(&mut *conn)
                .await
                .map_err(pg_err)?;
        }
    }
    Ok(())
}

/// Source database lineage generation stored outside rollback snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceGenerationStamp {
    /// Immutable origin lineage identifier.
    pub origin_lineage_id: String,
    /// Active database lineage identifier.
    pub lineage_id: String,
    /// Monotonic writer epoch incremented on restore or cutover.
    pub db_writer_epoch: u64,
    /// Must always be `true`: stored outside rollback snapshots.
    pub outside_rollback_snapshot: bool,
}

/// Consumer restore generation stored outside rollback snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConsumerGenerationStamp {
    /// Monotonic consumer restore generation counter.
    pub restore_generation: u64,
    /// Must always be `true`: stored outside rollback snapshots.
    pub outside_rollback_snapshot: bool,
}

/// Consistent PostgreSQL snapshot boundary `H`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotWatermark {
    /// Maximum committed change sequence visible at snapshot `H`.
    pub commit_seq: u64,
    /// Tie-breaker document identifier at snapshot `H`.
    pub tie_breaker_id: String,
    /// PostgreSQL WAL LSN captured at snapshot `H`.
    pub wal_lsn: String,
    /// PostgreSQL `pg_current_snapshot()` token at snapshot `H`.
    pub snapshot_tx_id: String,
}

/// Stored subscription registry row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionRecord {
    /// Owning organization identifier.
    pub org_id: String,
    /// Unique subscription identifier (`sub_...`).
    pub subscription_id: String,
    /// Stream code (`deal_settlement_projection_v1`).
    pub stream_code: String,
    /// Monotonic subscription version.
    pub subscription_version: u64,
    /// Trusted external identity namespace.
    pub external_system: String,
    /// Bound external deal UUIDv7.
    pub deal_uuid: String,
    /// Authorized role identifier.
    pub role_id: String,
    /// Authorized direction scope string.
    pub direction_scope: String,
    /// Whether this subscription is currently active.
    pub active: bool,
    /// Bound local policy epoch.
    pub policy_epoch: u64,
    /// Bound permission version recorded on refusal/recovery.
    pub permission_version: u64,
    /// Confirmed company link mapping version.
    pub mapping_version: u64,
    /// Confirmed placement assignment epoch.
    pub assignment_epoch: u64,
    /// Minimum compatible reader version (`major.minor`).
    pub min_reader_version: String,
    /// Sequence floor below which retention has expired (`stale_cursor`).
    pub retention_floor_seq: u64,
    /// Sequence floor below which history has been lost (`gap_detected`).
    pub history_lost_below_seq: u64,
    /// Source database lineage generation stamp.
    pub source_generation: SourceGenerationStamp,
    /// Consumer restore generation stamp.
    pub consumer_generation: ConsumerGenerationStamp,
    /// Optional revocation reason when inactive.
    pub revoked_reason: Option<String>,
    /// Last update timestamp (Unix ms).
    pub updated_at_ms: i64,
}

/// Change operation kinds carried by `deal_settlement_change_log`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SubscriptionChangeOp {
    /// Upsert of a deal invoice projection row.
    Upsert,
    /// Removal of a row from the projection.
    Delete,
    /// Access-revocation tombstone requiring copy deletion and clearing totals.
    TombstoneAccessRevoked,
    /// Hard reset signal requiring a fresh snapshot from a confirmed position.
    ResetRequired,
}

impl SubscriptionChangeOp {
    /// Returns the wire string representation of this change op.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upsert => "UPSERT",
            Self::Delete => "DELETE",
            Self::TombstoneAccessRevoked => "TOMBSTONE_ACCESS_REVOKED",
            Self::ResetRequired => "RESET_REQUIRED",
        }
    }

    /// Parses a wire string representation into [`SubscriptionChangeOp`].
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "UPSERT" => Ok(Self::Upsert),
            "DELETE" => Ok(Self::Delete),
            "TOMBSTONE_ACCESS_REVOKED" => Ok(Self::TombstoneAccessRevoked),
            "RESET_REQUIRED" => Ok(Self::ResetRequired),
            other => Err(ProblemDetails::from_code(
                "aifina.subscription.invalid_op",
                format!("unsupported subscription change op '{other}'"),
            )
            .with_status(422)),
        }
    }
}

/// One committed predecessor-linked change event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionChangeEvent {
    /// Unique event identifier.
    pub event_id: String,
    /// Predecessor event identifier (`None` only for the first event).
    pub prev_event_id: Option<String>,
    /// Monotonic commit sequence inside the subscription log.
    pub commit_seq: u64,
    /// Change operation kind.
    pub op_kind: SubscriptionChangeOp,
    /// Composite projection row key.
    pub row_key: String,
    /// External deal UUIDv7.
    pub deal_uuid: String,
    /// Local document identifier.
    pub invoice_id: DocumentId,
    /// Verified ISO 4217 currency code.
    pub currency: CurrencyCode,
    /// Informational settlement version label (`rN`; never used for arithmetic).
    pub settlement_version: String,
    /// Canonical RFC 8785 JCS SHA-256 digest (`sha256:...`).
    pub body_digest: String,
    /// Updated projection row (`None` for deletions and tombstones).
    pub row: Option<InvoiceRowV2>,
    /// Optional settlement batch ID deduplicating cancellation batches.
    pub batch_id: Option<String>,
    /// True when this delivery is an identical idempotent replay.
    pub is_idempotent_replay: bool,
}

/// Opaque cursor bound to subscription ownership, assignment epoch, and restore generations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionCursor {
    /// Owning organization identifier.
    pub org_id: String,
    /// Unique subscription identifier.
    pub subscription_id: String,
    /// Bound subscription version.
    pub subscription_version: u64,
    /// Bound projection stream code.
    pub stream_code: String,
    /// Bound deal UUIDv7.
    pub deal_uuid: String,
    /// Bound authorized role identifier.
    pub role_id: String,
    /// Bound direction scope string.
    pub direction_scope: String,
    /// Bound external identity namespace.
    pub external_system: String,
    /// Bound local policy epoch.
    pub policy_epoch: u64,
    /// Bound permission version.
    pub permission_version: u64,
    /// Bound company link mapping version.
    pub mapping_version: u64,
    /// Bound placement assignment epoch.
    pub assignment_epoch: u64,
    /// Bound immutable origin lineage ID.
    pub origin_lineage_id: String,
    /// Bound active lineage ID.
    pub lineage_id: String,
    /// Bound database writer epoch.
    pub db_writer_epoch: u64,
    /// Bound consumer restore generation.
    pub consumer_restore_generation: u64,
    /// Last consumed commit sequence.
    pub commit_seq: u64,
    /// Last consumed event ID for predecessor continuity check.
    pub last_event_id: Option<String>,
    /// Tie-breaker invoice ID at `commit_seq`.
    pub tie_breaker_id: String,
    /// Integrity tag over all cursor fields.
    pub tag: String,
}

impl SubscriptionCursor {
    fn compute_tag(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"aifina:deal_settlement_subscription_cursor:v1:");
        for part in [
            self.org_id.as_str(),
            self.subscription_id.as_str(),
            self.stream_code.as_str(),
            self.deal_uuid.as_str(),
            self.role_id.as_str(),
            self.direction_scope.as_str(),
            self.external_system.as_str(),
            self.origin_lineage_id.as_str(),
            self.lineage_id.as_str(),
            self.last_event_id.as_deref().unwrap_or(""),
            self.tie_breaker_id.as_str(),
        ] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part.as_bytes());
        }
        for n in [
            self.subscription_version,
            self.policy_epoch,
            self.permission_version,
            self.mapping_version,
            self.assignment_epoch,
            self.db_writer_epoch,
            self.consumer_restore_generation,
            self.commit_seq,
        ] {
            h.update(n.to_be_bytes());
        }
        format!("{:x}", h.finalize())[..24].to_owned()
    }

    /// Encodes and integrity-tags the cursor as lowercase hex.
    #[must_use]
    pub fn encode(&self) -> String {
        let mut stamped = self.clone();
        stamped.tag = stamped.compute_tag();
        let bytes = serde_json::to_vec(&stamped).unwrap_or_default();
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Decodes and integrity-verifies a hex-encoded cursor token.
    pub fn decode(token: &str) -> Result<Self, ProblemDetails> {
        if token.is_empty() || token.len() > 4096 || !token.len().is_multiple_of(2) {
            return Err(sub_problem(
                "aifina.subscription.stale_cursor",
                409,
                "Malformed subscription cursor; resnapshot from confirmed position.",
            ));
        }
        let mut bytes = Vec::with_capacity(token.len() / 2);
        let raw = token.as_bytes();
        for pair in raw.as_chunks::<2>().0 {
            let pair_str = std::str::from_utf8(pair).map_err(|_| {
                sub_problem(
                    "aifina.subscription.stale_cursor",
                    409,
                    "Invalid subscription cursor encoding; resnapshot from confirmed position.",
                )
            })?;
            let byte = u8::from_str_radix(pair_str, 16).map_err(|_| {
                sub_problem(
                    "aifina.subscription.stale_cursor",
                    409,
                    "Invalid subscription cursor encoding; resnapshot from confirmed position.",
                )
            })?;
            bytes.push(byte);
        }
        let parsed: Self = serde_json::from_slice(&bytes).map_err(|_| {
            sub_problem(
                "aifina.subscription.stale_cursor",
                409,
                "Invalid subscription cursor payload; resnapshot from confirmed position.",
            )
        })?;
        if parsed.tag != parsed.compute_tag() {
            return Err(sub_problem(
                "aifina.subscription.stale_cursor",
                409,
                "Subscription cursor integrity tag mismatch; resnapshot from confirmed position.",
            ));
        }
        Ok(parsed)
    }
}

/// Consistent snapshot envelope captured at boundary `H`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionSnapshotPage {
    /// Contract major version (`"1"`).
    pub contract_version: String,
    /// Schema minor version (`"1.0"`).
    pub schema_version: String,
    /// Dedicated projection stream code.
    pub stream_code: String,
    /// Always `true`: excluded from legacy `export_cursors`.
    pub legacy_export_cursors_excluded: bool,
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// Subscription identifier.
    pub subscription_id: String,
    /// Monotonic subscription version.
    pub subscription_version: u64,
    /// Authorized role identifier.
    pub role_id: String,
    /// Authorized direction scope string.
    pub direction_scope: String,
    /// Active local policy epoch.
    pub policy_epoch: u64,
    /// Bound permission version.
    pub permission_version: u64,
    /// Confirmed company link mapping version.
    pub mapping_version: u64,
    /// Confirmed placement assignment epoch.
    pub assignment_epoch: u64,
    /// Source database lineage generation stamp.
    pub source_generation: SourceGenerationStamp,
    /// Consumer restore generation stamp.
    pub consumer_generation: ConsumerGenerationStamp,
    /// Deterministic snapshot token.
    pub snapshot_token: String,
    /// Informational settlement version label (`rN`).
    pub settlement_version: String,
    /// Snapshot boundary watermark `H`.
    pub watermark: SnapshotWatermark,
    /// Source UTC timestamp (RFC 3339).
    pub source_time_utc: String,
    /// True when the snapshot is complete with zero discrepancies.
    pub complete: bool,
    /// Per-currency aggregate totals (`None` whenever `complete == false`).
    pub totals_by_currency: Option<Vec<CurrencyTotalV2>>,
    /// Visible invoice settlement rows at boundary `H`.
    pub rows: Vec<InvoiceRowV2>,
    /// Opaque continuation cursor bound to watermark `H`.
    pub next_cursor: String,
}

/// Change tail page returned strictly after a validated cursor boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionChangePage {
    /// Contract major version (`"1"`).
    pub contract_version: String,
    /// Schema minor version (`"1.0"`).
    pub schema_version: String,
    /// Dedicated projection stream code.
    pub stream_code: String,
    /// Always `true`: excluded from legacy `export_cursors`.
    pub legacy_export_cursors_excluded: bool,
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// Subscription identifier.
    pub subscription_id: String,
    /// Monotonic subscription version.
    pub subscription_version: u64,
    /// Confirmed placement assignment epoch.
    pub assignment_epoch: u64,
    /// Source database lineage generation stamp.
    pub source_generation: SourceGenerationStamp,
    /// Consumer restore generation stamp.
    pub consumer_generation: ConsumerGenerationStamp,
    /// Starting exclusive commit sequence of this page.
    pub from_commit_seq: u64,
    /// Ending inclusive commit sequence of this page.
    pub to_commit_seq: u64,
    /// Whether the subscription remains active.
    pub subscription_active: bool,
    /// Predecessor-linked ordered change events.
    pub events: Vec<SubscriptionChangeEvent>,
    /// True when additional committed events follow.
    pub has_more: bool,
    /// Opaque continuation cursor at `to_commit_seq`.
    pub next_cursor: String,
}

/// Constructs a structured RFC 9457 subscription problem.
pub fn sub_problem(code: &str, status: u16, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string())
        .with_status(status)
        .with_hint("Stop advancing this cursor and resnapshot from the confirmed position.")
}

/// Rejects legacy `account_62_receivables` / `export_cursors` streams.
pub fn validate_subscription_stream(stream_code: &str) -> Result<(), ProblemDetails> {
    if stream_code != SUBSCRIPTION_STREAM_CODE {
        return Err(sub_problem(
            "aifina.subscription.legacy_stream_rejected",
            422,
            format!(
                "Stream '{stream_code}' is excluded; expected '{SUBSCRIPTION_STREAM_CODE}' (separate from legacy export_cursors)."
            ),
        ));
    }
    Ok(())
}

/// Rejects incompatible `N-1` readers cleanly with HTTP `426`.
pub fn validate_reader_version(
    reader_version: &str,
    min_version: &str,
) -> Result<(), ProblemDetails> {
    let parse_ver = |v: &str| -> Option<(u64, u64)> {
        let (maj, min) = v.split_once('.')?;
        Some((maj.parse().ok()?, min.parse().ok()?))
    };
    let (Some(rv), Some(mv)) = (parse_ver(reader_version), parse_ver(min_version)) else {
        return Err(sub_problem(
            "aifina.subscription.unsupported_reader_version",
            426,
            format!(
                "Unrecognized readerVersion '{reader_version}'; minReaderVersion is '{min_version}'."
            ),
        ));
    };
    if rv < mv {
        return Err(sub_problem(
            "aifina.subscription.unsupported_reader_version",
            426,
            format!("Reader version '{reader_version}' is below minReaderVersion '{min_version}'."),
        ));
    }
    Ok(())
}

/// Computes canonical RFC 8785 JCS `sha256:...` digest for a change event body.
pub fn compute_event_body_digest(
    op_kind: SubscriptionChangeOp,
    row_key: &str,
    settlement_version: &str,
    row: Option<&InvoiceRowV2>,
) -> Result<String, ProblemDetails> {
    let payload = serde_json::json!({
        "opKind": op_kind.as_str(),
        "rowKey": row_key,
        "settlementVersion": settlement_version,
        "row": row,
    });
    let hex = jcs_sha256_hex(&payload).map_err(db_err)?;
    Ok(format!("sha256:{hex}"))
}

/// Verifies contiguous predecessor links without arithmetic on IDs or `rN` labels.
pub fn verify_event_chain(
    expected_prev_event_id: Option<&str>,
    events: &[SubscriptionChangeEvent],
) -> Result<(), ProblemDetails> {
    let mut prev = expected_prev_event_id;
    for ev in events {
        if let Some(exp) = prev
            && ev.prev_event_id.as_deref() != Some(exp)
        {
            return Err(sub_problem(
                "aifina.subscription.gap_detected",
                409,
                format!(
                    "Predecessor link broken before '{}': expected prevEventId '{exp}', got {:?}.",
                    ev.event_id, ev.prev_event_id
                ),
            ));
        }
        prev = Some(ev.event_id.as_str());
    }
    Ok(())
}

/// Registers (or inserts) a projection subscription row. Rejects legacy stream codes.
pub async fn register_subscription(
    conn: &mut PgConnection,
    rec: &SubscriptionRecord,
) -> Result<(), ProblemDetails> {
    validate_subscription_stream(&rec.stream_code)?;
    sqlx::query(
        "INSERT INTO public.deal_settlement_subscription (
            org_id, subscription_id, stream_code, subscription_version,
            external_system, deal_uuid, role_id, direction_scope, active,
            policy_epoch, permission_version, mapping_version, assignment_epoch,
            min_reader_version, retention_floor_seq, history_lost_below_seq,
            origin_lineage_id, lineage_id, db_writer_epoch, consumer_restore_generation,
            revoked_reason, updated_at_ms
         ) VALUES (
            $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22
         )
         ON CONFLICT (org_id, subscription_id) DO UPDATE SET
            subscription_version = EXCLUDED.subscription_version,
            active = EXCLUDED.active,
            policy_epoch = EXCLUDED.policy_epoch,
            permission_version = EXCLUDED.permission_version,
            mapping_version = EXCLUDED.mapping_version,
            assignment_epoch = EXCLUDED.assignment_epoch,
            min_reader_version = EXCLUDED.min_reader_version,
            retention_floor_seq = EXCLUDED.retention_floor_seq,
            history_lost_below_seq = EXCLUDED.history_lost_below_seq,
            lineage_id = EXCLUDED.lineage_id,
            db_writer_epoch = EXCLUDED.db_writer_epoch,
            consumer_restore_generation = EXCLUDED.consumer_restore_generation,
            revoked_reason = EXCLUDED.revoked_reason,
            updated_at_ms = EXCLUDED.updated_at_ms",
    )
    .bind(&rec.org_id)
    .bind(&rec.subscription_id)
    .bind(&rec.stream_code)
    .bind(i64::try_from(rec.subscription_version).map_err(db_err)?)
    .bind(&rec.external_system)
    .bind(&rec.deal_uuid)
    .bind(&rec.role_id)
    .bind(&rec.direction_scope)
    .bind(rec.active)
    .bind(i64::try_from(rec.policy_epoch).map_err(db_err)?)
    .bind(i64::try_from(rec.permission_version).map_err(db_err)?)
    .bind(i64::try_from(rec.mapping_version).map_err(db_err)?)
    .bind(i64::try_from(rec.assignment_epoch).map_err(db_err)?)
    .bind(&rec.min_reader_version)
    .bind(i64::try_from(rec.retention_floor_seq).map_err(db_err)?)
    .bind(i64::try_from(rec.history_lost_below_seq).map_err(db_err)?)
    .bind(&rec.source_generation.origin_lineage_id)
    .bind(&rec.source_generation.lineage_id)
    .bind(i64::try_from(rec.source_generation.db_writer_epoch).map_err(db_err)?)
    .bind(i64::try_from(rec.consumer_generation.restore_generation).map_err(db_err)?)
    .bind(&rec.revoked_reason)
    .bind(rec.updated_at_ms)
    .execute(&mut *conn)
    .await
    .map_err(pg_err)?;
    Ok(())
}

/// Loads a subscription row by `(org_id, subscription_id)`.
pub async fn load_subscription(
    conn: &mut PgConnection,
    org_id: &str,
    subscription_id: &str,
) -> Result<SubscriptionRecord, ProblemDetails> {
    let row = sqlx::query(
        "SELECT org_id, subscription_id, stream_code, subscription_version,
                external_system, deal_uuid, role_id, direction_scope, active,
                policy_epoch, permission_version, mapping_version, assignment_epoch,
                min_reader_version, retention_floor_seq, history_lost_below_seq,
                origin_lineage_id, lineage_id, db_writer_epoch, consumer_restore_generation,
                revoked_reason, updated_at_ms
         FROM public.deal_settlement_subscription
         WHERE org_id = $1 AND subscription_id = $2",
    )
    .bind(org_id)
    .bind(subscription_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(pg_err)?
    .ok_or_else(|| {
        sub_problem(
            "aifina.subscription.inactive",
            404,
            "Deal settlement subscription not found for this organization.",
        )
    })?;
    let u = |c: &str| -> Result<u64, ProblemDetails> {
        let v: i64 = row.try_get(c).map_err(db_err)?;
        u64::try_from(v).map_err(db_err)
    };
    Ok(SubscriptionRecord {
        org_id: row.try_get("org_id").map_err(db_err)?,
        subscription_id: row.try_get("subscription_id").map_err(db_err)?,
        stream_code: row.try_get("stream_code").map_err(db_err)?,
        subscription_version: u("subscription_version")?,
        external_system: row.try_get("external_system").map_err(db_err)?,
        deal_uuid: row.try_get("deal_uuid").map_err(db_err)?,
        role_id: row.try_get("role_id").map_err(db_err)?,
        direction_scope: row.try_get("direction_scope").map_err(db_err)?,
        active: row.try_get("active").map_err(db_err)?,
        policy_epoch: u("policy_epoch")?,
        permission_version: u("permission_version")?,
        mapping_version: u("mapping_version")?,
        assignment_epoch: u("assignment_epoch")?,
        min_reader_version: row.try_get("min_reader_version").map_err(db_err)?,
        retention_floor_seq: u("retention_floor_seq")?,
        history_lost_below_seq: u("history_lost_below_seq")?,
        source_generation: SourceGenerationStamp {
            origin_lineage_id: row.try_get("origin_lineage_id").map_err(db_err)?,
            lineage_id: row.try_get("lineage_id").map_err(db_err)?,
            db_writer_epoch: u("db_writer_epoch")?,
            outside_rollback_snapshot: true,
        },
        consumer_generation: ConsumerGenerationStamp {
            restore_generation: u("consumer_restore_generation")?,
            outside_rollback_snapshot: true,
        },
        revoked_reason: row.try_get("revoked_reason").map_err(db_err)?,
        updated_at_ms: row.try_get("updated_at_ms").map_err(db_err)?,
    })
}

/// Appends one predecessor-linked change event to `deal_settlement_change_log`.
///
/// - Identical `(event_id, body_digest)` is returned as an idempotent replay (0 new rows).
/// - Conflicting `body_digest` for an existing `event_id` returns `409 aifina.subscription.body_conflict`.
/// - Duplicate `(batch_id, invoice_id)` returns the existing event so cancellations appear once.
#[allow(clippy::too_many_arguments)]
pub async fn append_change_event(
    conn: &mut PgConnection,
    org_id: &str,
    subscription_id: &str,
    event_id: &str,
    prev_event_id: Option<&str>,
    op_kind: SubscriptionChangeOp,
    row_key: &str,
    deal_uuid: &str,
    invoice_id: &DocumentId,
    currency: CurrencyCode,
    settlement_version: &str,
    row: Option<&InvoiceRowV2>,
    batch_id: Option<&str>,
    recorded_at_ms: i64,
) -> Result<(u64, bool), ProblemDetails> {
    let body_digest = compute_event_body_digest(op_kind, row_key, settlement_version, row)?;
    if let Some(existing) = sqlx::query(
        "SELECT commit_seq, body_digest FROM public.deal_settlement_change_log
         WHERE org_id = $1 AND subscription_id = $2 AND event_id = $3",
    )
    .bind(org_id)
    .bind(subscription_id)
    .bind(event_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(pg_err)?
    {
        let seq: i64 = existing.try_get("commit_seq").map_err(db_err)?;
        let old_digest: String = existing.try_get("body_digest").map_err(db_err)?;
        if old_digest != body_digest {
            return Err(sub_problem(
                "aifina.subscription.body_conflict",
                409,
                format!("Event '{event_id}' already exists with a different bodyDigest."),
            ));
        }
        return Ok((u64::try_from(seq).map_err(db_err)?, true));
    }
    if let Some(bid) = batch_id
        && let Some(existing_seq) = sqlx::query_scalar::<_, i64>(
            "SELECT commit_seq FROM public.deal_settlement_change_log
             WHERE org_id = $1 AND subscription_id = $2 AND batch_id = $3 AND invoice_id = $4",
        )
        .bind(org_id)
        .bind(subscription_id)
        .bind(bid)
        .bind(invoice_id.as_str())
        .fetch_optional(&mut *conn)
        .await
        .map_err(pg_err)?
    {
        return Ok((u64::try_from(existing_seq).map_err(db_err)?, true));
    }
    let payload_json = row.map(serde_json::to_string).transpose().map_err(db_err)?;
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO public.deal_settlement_change_log (
            org_id, subscription_id, event_id, prev_event_id, op_kind,
            row_key, deal_uuid, invoice_id, currency, settlement_version,
            body_digest, payload_json, batch_id, recorded_at_ms
         ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::jsonb,$13,$14)
         RETURNING commit_seq",
    )
    .bind(org_id)
    .bind(subscription_id)
    .bind(event_id)
    .bind(prev_event_id)
    .bind(op_kind.as_str())
    .bind(row_key)
    .bind(deal_uuid)
    .bind(invoice_id.as_str())
    .bind(currency.as_str())
    .bind(settlement_version)
    .bind(&body_digest)
    .bind(payload_json)
    .bind(batch_id)
    .bind(recorded_at_ms)
    .fetch_one(&mut *conn)
    .await
    .map_err(pg_err)?;
    Ok((u64::try_from(seq).map_err(db_err)?, false))
}

fn check_subscription_binding(
    sub: &SubscriptionRecord,
    ctx: &TenantCtx,
    stream_code: &str,
    reader_version: &str,
    expected_assignment_epoch: u64,
    expected_consumer_gen: u64,
) -> Result<(), ProblemDetails> {
    validate_subscription_stream(stream_code)?;
    validate_reader_version(reader_version, &sub.min_reader_version)?;
    if !sub.active {
        return Err(sub_problem(
            "aifina.subscription.inactive",
            403,
            "Subscription is inactive or revoked; stop cursor and re-subscribe after authorization.",
        ));
    }
    if sub.org_id != ctx.org_id.as_str()
        || sub.role_id != ctx.active_role_id
        || sub.direction_scope != ctx.visible_direction_ids
        || sub.policy_epoch != ctx.policy_epoch
    {
        return Err(sub_problem(
            "aifina.subscription.stale_cursor",
            409,
            "Subscription scope or policyEpoch no longer matches caller session.",
        ));
    }
    if sub.assignment_epoch != expected_assignment_epoch {
        return Err(sub_problem(
            "aifina.subscription.assignment_changed",
            409,
            format!(
                "Assignment epoch changed: cursor/task bound to {expected_assignment_epoch}, active is {}.",
                sub.assignment_epoch
            ),
        ));
    }
    if sub.consumer_generation.restore_generation != expected_consumer_gen {
        return Err(sub_problem(
            "aifina.subscription.generation_mismatch",
            409,
            "Consumer restoreGeneration mismatch; writes and cursor stopped pending reconciliation.",
        ));
    }
    Ok(())
}

/// Captures a consistent snapshot at boundary `H` inside a dedicated `REPEATABLE READ READ ONLY`
/// PostgreSQL 19 transaction.
pub async fn capture_consistent_snapshot_h(
    pool: &PgPool,
    ctx: &TenantCtx,
    subscription_id: &str,
    stream_code: &str,
    reader_version: &str,
    expected_consumer_gen: u64,
    params: &DealReadParams<'_>,
) -> Result<SubscriptionSnapshotPage, ProblemDetails> {
    let mut tx = pool.begin().await.map_err(pg_err)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(pg_err)?;
    let page = read_consistent_snapshot_h_in_tx(
        tx.acquire().await.map_err(pg_err)?,
        ctx,
        subscription_id,
        stream_code,
        reader_version,
        expected_consumer_gen,
        params,
    )
    .await?;
    tx.commit().await.map_err(pg_err)?;
    Ok(page)
}

/// Captures snapshot boundary `H` using an already-open `REPEATABLE READ` transaction connection.
pub async fn read_consistent_snapshot_h_in_tx(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    subscription_id: &str,
    stream_code: &str,
    reader_version: &str,
    expected_consumer_gen: u64,
    params: &DealReadParams<'_>,
) -> Result<SubscriptionSnapshotPage, ProblemDetails> {
    let sub = load_subscription(conn, ctx.org_id.as_str(), subscription_id).await?;
    check_subscription_binding(
        &sub,
        ctx,
        stream_code,
        reader_version,
        params.assignment_epoch,
        expected_consumer_gen,
    )?;
    let snap = read_deal_snapshot_v2(conn, ctx, params).await?;
    let wm_row = sqlx::query(
        "SELECT
            COALESCE((
                SELECT MAX(commit_seq) FROM public.deal_settlement_change_log
                WHERE org_id = $1 AND subscription_id = $2
            ), 0) AS max_seq,
            (
                SELECT event_id FROM public.deal_settlement_change_log
                WHERE org_id = $1 AND subscription_id = $2
                ORDER BY commit_seq DESC LIMIT 1
            ) AS last_event_id,
            CASE WHEN pg_is_in_recovery()
                 THEN pg_last_wal_replay_lsn()
                 ELSE pg_current_wal_lsn()
            END::text AS wal_lsn,
            pg_current_snapshot()::text AS snap_tx",
    )
    .bind(ctx.org_id.as_str())
    .bind(subscription_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(pg_err)?;
    let max_seq: i64 = wm_row.try_get("max_seq").map_err(db_err)?;
    let commit_seq = u64::try_from(max_seq).map_err(db_err)?;
    let last_event_id: Option<String> = wm_row.try_get("last_event_id").map_err(db_err)?;
    let wal_lsn: String = wm_row.try_get("wal_lsn").map_err(db_err)?;
    let snapshot_tx_id: String = wm_row.try_get("snap_tx").map_err(db_err)?;
    let tie_breaker_id = snap
        .items
        .last()
        .map_or_else(String::new, |r| r.invoice_id.as_str().to_owned());

    let cursor = SubscriptionCursor {
        org_id: sub.org_id.clone(),
        subscription_id: sub.subscription_id.clone(),
        subscription_version: sub.subscription_version,
        stream_code: sub.stream_code.clone(),
        deal_uuid: params.deal_uuid.clone(),
        role_id: sub.role_id.clone(),
        direction_scope: sub.direction_scope.clone(),
        external_system: sub.external_system.clone(),
        policy_epoch: sub.policy_epoch,
        permission_version: sub.permission_version,
        mapping_version: sub.mapping_version,
        assignment_epoch: sub.assignment_epoch,
        origin_lineage_id: sub.source_generation.origin_lineage_id.clone(),
        lineage_id: sub.source_generation.lineage_id.clone(),
        db_writer_epoch: sub.source_generation.db_writer_epoch,
        consumer_restore_generation: sub.consumer_generation.restore_generation,
        commit_seq,
        last_event_id,
        tie_breaker_id: tie_breaker_id.clone(),
        tag: String::new(),
    };
    Ok(SubscriptionSnapshotPage {
        contract_version: SUBSCRIPTION_CONTRACT_VERSION.to_owned(),
        schema_version: SUBSCRIPTION_SCHEMA_VERSION.to_owned(),
        stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
        legacy_export_cursors_excluded: true,
        org_id: ctx.org_id.clone(),
        subscription_id: sub.subscription_id,
        subscription_version: sub.subscription_version,
        role_id: sub.role_id,
        direction_scope: sub.direction_scope,
        policy_epoch: sub.policy_epoch,
        permission_version: sub.permission_version,
        mapping_version: sub.mapping_version,
        assignment_epoch: sub.assignment_epoch,
        source_generation: sub.source_generation,
        consumer_generation: sub.consumer_generation,
        snapshot_token: snap.snapshot,
        settlement_version: snap.settlement_version,
        watermark: SnapshotWatermark {
            commit_seq,
            tie_breaker_id,
            wal_lsn,
            snapshot_tx_id,
        },
        source_time_utc: format_utc_rfc3339(params.source_ms),
        complete: snap.complete,
        totals_by_currency: snap.totals_by_currency,
        rows: snap.items,
        next_cursor: cursor.encode(),
    })
}

/// Reads the continuous change tail strictly after `cursor_token` for an active subscription.
pub async fn read_change_tail_after_h(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    stream_code: &str,
    reader_version: &str,
    cursor_token: &str,
    limit: u32,
) -> Result<SubscriptionChangePage, ProblemDetails> {
    let cursor = SubscriptionCursor::decode(cursor_token)?;
    let sub = load_subscription(conn, ctx.org_id.as_str(), &cursor.subscription_id).await?;
    check_subscription_binding(
        &sub,
        ctx,
        stream_code,
        reader_version,
        cursor.assignment_epoch,
        cursor.consumer_restore_generation,
    )?;
    if cursor.stream_code != SUBSCRIPTION_STREAM_CODE {
        return Err(sub_problem(
            "aifina.subscription.legacy_stream_rejected",
            422,
            "Cursor belongs to a legacy/unsupported stream.",
        ));
    }
    if cursor.subscription_version != sub.subscription_version
        || cursor.permission_version != sub.permission_version
        || cursor.mapping_version != sub.mapping_version
        || cursor.origin_lineage_id != sub.source_generation.origin_lineage_id
        || cursor.lineage_id != sub.source_generation.lineage_id
        || cursor.db_writer_epoch != sub.source_generation.db_writer_epoch
    {
        return Err(sub_problem(
            "aifina.subscription.generation_mismatch",
            409,
            "Cursor subscription version, permissions, or database lineage changed; resnapshot required.",
        ));
    }
    // Distinguish history loss from retention expiry explicitly.
    if cursor.commit_seq < sub.history_lost_below_seq {
        return Err(sub_problem(
            "aifina.subscription.gap_detected",
            409,
            format!(
                "History lost below seq {} (cursor at {}); resnapshot from confirmed position.",
                sub.history_lost_below_seq, cursor.commit_seq
            ),
        ));
    }
    if cursor.commit_seq < sub.retention_floor_seq {
        return Err(sub_problem(
            "aifina.subscription.stale_cursor",
            409,
            format!(
                "Retention expired before seq {} (cursor at {}); resnapshot from confirmed position.",
                sub.retention_floor_seq, cursor.commit_seq
            ),
        ));
    }
    let page_limit = i64::from(limit.clamp(1, MAX_CHANGE_PAGE_LIMIT));
    let rows = sqlx::query(
        "SELECT commit_seq, event_id, prev_event_id, op_kind, row_key,
                deal_uuid, invoice_id, currency, settlement_version,
                body_digest, payload_json::text AS payload_text, batch_id
         FROM public.deal_settlement_change_log
         WHERE org_id = $1 AND subscription_id = $2 AND commit_seq > $3
         ORDER BY commit_seq ASC
         LIMIT $4",
    )
    .bind(&sub.org_id)
    .bind(&sub.subscription_id)
    .bind(i64::try_from(cursor.commit_seq).map_err(db_err)?)
    .bind(page_limit + 1)
    .fetch_all(&mut *conn)
    .await
    .map_err(pg_err)?;

    let has_more = rows.len() as i64 > page_limit;
    let take_n = usize::try_from(page_limit).unwrap_or(50);
    let mut events = Vec::with_capacity(rows.len().min(take_n));
    for r in rows.into_iter().take(take_n) {
        let payload: Option<String> = r.try_get("payload_text").map_err(db_err)?;
        let row: Option<InvoiceRowV2> = payload
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(db_err)?;
        events.push(SubscriptionChangeEvent {
            event_id: r.try_get("event_id").map_err(db_err)?,
            prev_event_id: r.try_get("prev_event_id").map_err(db_err)?,
            commit_seq: u64::try_from(r.try_get::<i64, _>("commit_seq").map_err(db_err)?)
                .map_err(db_err)?,
            op_kind: SubscriptionChangeOp::parse(
                &r.try_get::<String, _>("op_kind").map_err(db_err)?,
            )?,
            row_key: r.try_get("row_key").map_err(db_err)?,
            deal_uuid: r.try_get("deal_uuid").map_err(db_err)?,
            invoice_id: DocumentId::parse(&r.try_get::<String, _>("invoice_id").map_err(db_err)?)
                .map_err(db_err)?,
            currency: CurrencyCode::parse(&r.try_get::<String, _>("currency").map_err(db_err)?)
                .map_err(db_err)?,
            settlement_version: r.try_get("settlement_version").map_err(db_err)?,
            body_digest: r.try_get("body_digest").map_err(db_err)?,
            row,
            batch_id: r.try_get("batch_id").map_err(db_err)?,
            is_idempotent_replay: false,
        });
    }
    verify_event_chain(cursor.last_event_id.as_deref(), &events)?;

    let to_commit_seq = events.last().map_or(cursor.commit_seq, |e| e.commit_seq);
    let mut next_cursor = cursor.clone();
    next_cursor.commit_seq = to_commit_seq;
    if let Some(last) = events.last() {
        next_cursor.last_event_id = Some(last.event_id.clone());
        next_cursor.tie_breaker_id = last.invoice_id.as_str().to_owned();
    }
    Ok(SubscriptionChangePage {
        contract_version: SUBSCRIPTION_CONTRACT_VERSION.to_owned(),
        schema_version: SUBSCRIPTION_SCHEMA_VERSION.to_owned(),
        stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
        legacy_export_cursors_excluded: true,
        org_id: ctx.org_id.clone(),
        subscription_id: sub.subscription_id,
        subscription_version: sub.subscription_version,
        assignment_epoch: sub.assignment_epoch,
        source_generation: sub.source_generation,
        consumer_generation: sub.consumer_generation,
        from_commit_seq: cursor.commit_seq,
        to_commit_seq,
        subscription_active: sub.active,
        events,
        has_more,
        next_cursor: next_cursor.encode(),
    })
}

/// Dispatches `SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW` and
/// `SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW` on an open PG transaction.
pub async fn execute_subscription_query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    view_key: &str,
    filters: &serde_json::Value,
    default_now_ms: i64,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    let stream_code = filters["streamCode"].as_str().unwrap_or("");
    let reader_version = filters["readerVersion"].as_str().unwrap_or("");
    if view_key == aifina_bridges::sibling::settlement_v2::SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW
    {
        let sub_id = filters["subscriptionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                sub_problem(
                    "aifina.subscription.inactive",
                    422,
                    "missing subscriptionId",
                )
            })?;
        let consumer_gen = filters["consumerRestoreGeneration"]
            .as_u64()
            .filter(|&v| v > 0)
            .ok_or_else(|| {
                sub_problem(
                    "aifina.subscription.generation_mismatch",
                    422,
                    "missing consumerRestoreGeneration",
                )
            })?;
        let params = DealReadParams::from_filters(filters, default_now_ms)?;
        let snap = read_consistent_snapshot_h_in_tx(
            conn,
            ctx,
            sub_id,
            stream_code,
            reader_version,
            consumer_gen,
            &params,
        )
        .await?;
        let next_cursor = Some(snap.next_cursor.clone());
        return Ok(aifina_ports::QueryPage {
            data: serde_json::to_value(snap).map_err(db_err)?,
            next_cursor,
        });
    }
    if view_key == aifina_bridges::sibling::settlement_v2::SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW {
        let cursor_tok = filters["cursor"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                sub_problem(
                    "aifina.subscription.stale_cursor",
                    422,
                    "missing subscription cursor",
                )
            })?;
        let limit = filters["limit"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(MAX_CHANGE_PAGE_LIMIT);
        let page =
            read_change_tail_after_h(conn, ctx, stream_code, reader_version, cursor_tok, limit)
                .await?;
        if let Some(req_consumer_gen) = filters["consumerRestoreGeneration"].as_u64()
            && req_consumer_gen != page.consumer_generation.restore_generation
        {
            return Err(sub_problem(
                "aifina.subscription.generation_mismatch",
                409,
                "Caller consumerRestoreGeneration does not match active subscription generation.",
            ));
        }
        if let Some(req_assign) = filters["assignmentEpoch"].as_u64()
            && req_assign != page.assignment_epoch
        {
            return Err(sub_problem(
                "aifina.subscription.assignment_changed",
                409,
                "Caller assignmentEpoch does not match active subscription assignment.",
            ));
        }
        let next_cursor = Some(page.next_cursor.clone());
        return Ok(aifina_ports::QueryPage {
            data: serde_json::to_value(page).map_err(db_err)?,
            next_cursor,
        });
    }
    Err(sub_problem(
        "aifina.subscription.inactive",
        404,
        "unknown subscription view",
    ))
}

/// Result tuple `(rows, complete, totals_by_currency, effect_count)` returned by [`apply_tail_to_snapshot`].
pub type TailApplyResult = (Vec<InvoiceRowV2>, bool, Option<Vec<CurrencyTotalV2>>, u64);

/// Applies a verified change tail to a snapshot copy, deduplicating identical replays and
/// rejecting conflicting bodies for the same `event_id`.
///
/// Returns `(rows, complete, totals_by_currency, effect_count)`.
pub fn apply_tail_to_snapshot(
    base_rows: &[InvoiceRowV2],
    events: &[SubscriptionChangeEvent],
) -> Result<TailApplyResult, ProblemDetails> {
    let mut by_key: BTreeMap<String, InvoiceRowV2> = base_rows
        .iter()
        .cloned()
        .map(|r| (r.row_key.clone(), r))
        .collect();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_batches: BTreeSet<String> = BTreeSet::new();
    let mut revoked = false;
    let mut effects: u64 = 0;

    for ev in events {
        if let Some(prev_digest) = seen.get(&ev.event_id) {
            if prev_digest != &ev.body_digest {
                return Err(sub_problem(
                    "aifina.subscription.body_conflict",
                    409,
                    format!(
                        "Conflicting bodyDigest for replayed event '{}'.",
                        ev.event_id
                    ),
                ));
            }
            continue;
        }
        if let Some(ref bid) = ev.batch_id
            && !seen_batches.insert(format!("{bid}:{}", ev.invoice_id.as_str()))
        {
            continue;
        }
        seen.insert(ev.event_id.clone(), ev.body_digest.clone());
        match ev.op_kind {
            SubscriptionChangeOp::Upsert => {
                if let Some(ref row) = ev.row {
                    by_key.insert(ev.row_key.clone(), row.clone());
                    effects += 1;
                }
            }
            SubscriptionChangeOp::Delete => {
                by_key.remove(&ev.row_key);
                effects += 1;
            }
            SubscriptionChangeOp::TombstoneAccessRevoked => {
                by_key.remove(&ev.row_key);
                revoked = true;
                effects += 1;
            }
            SubscriptionChangeOp::ResetRequired => {
                return Err(sub_problem(
                    "aifina.subscription.stale_cursor",
                    409,
                    "RESET_REQUIRED received; resnapshot from confirmed position.",
                ));
            }
        }
    }
    let rows: Vec<InvoiceRowV2> = by_key.into_values().collect();
    let totals = if revoked {
        None
    } else {
        compute_totals_by_currency(&rows)
    };
    let complete = !revoked && totals.is_some();
    Ok((rows, complete, totals, effects))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_bridges::sibling::settlement_v2::{DocumentStatusV2, SettlementStateV2};
    use aifina_core::WireMoney;

    fn sample_row(id: &str, paid: i64, due: i64) -> InvoiceRowV2 {
        let rub = CurrencyCode::RUB;
        InvoiceRowV2 {
            row_key: format!("org_1:deal_1:{id}:RUB"),
            invoice_id: DocumentId::parse(id).expect("doc id"),
            number: "183".to_owned(),
            date: "2026-12-16".to_owned(),
            currency: rub,
            document_status: DocumentStatusV2::Posted,
            settlement_state: if paid == 0 {
                SettlementStateV2::Unpaid
            } else {
                SettlementStateV2::Partial
            },
            document_revision: "1".to_owned(),
            settlement_version: "r12".to_owned(),
            snapshot: "snap_test".to_owned(),
            total_gross: WireMoney::new(paid + due, rub),
            paid: WireMoney::new(paid, rub),
            due: WireMoney::new(due, rub),
            open_item_present: true,
            history_available: paid > 0,
            discrepancy_code: None,
            allowed_actions: vec!["view".to_owned()],
        }
    }

    #[test]
    fn rejects_legacy_stream_and_old_reader() {
        assert!(validate_subscription_stream(SUBSCRIPTION_STREAM_CODE).is_ok());
        let err = validate_subscription_stream("account_62_receivables").unwrap_err();
        assert_eq!(err.code, "aifina.subscription.legacy_stream_rejected");
        assert_eq!(err.status, 422);

        assert!(validate_reader_version("1.0", "1.0").is_ok());
        let old = validate_reader_version("0.9", "1.0").unwrap_err();
        assert_eq!(old.code, "aifina.subscription.unsupported_reader_version");
        assert_eq!(old.status, 426);
    }

    #[test]
    fn z303_chain_replay_conflict_and_access_revoked_tombstone() {
        let doc_a = "doc_01J9Z8K4M2N6P8Q0R2S4T6V183";
        let doc_b = "doc_01J9Z8K4M2N6P8Q0R2S4T6V184";
        let r11_a = sample_row(doc_a, 400_000, 600_000);
        let r11_b = sample_row(doc_b, 0, 250_000);
        let r12_a = sample_row(doc_a, 700_000, 300_000);
        let r13_a = sample_row(doc_a, 500_000, 500_000);

        let e12 = SubscriptionChangeEvent {
            event_id: "evt_r12_0001".to_owned(),
            prev_event_id: None,
            commit_seq: 1,
            op_kind: SubscriptionChangeOp::Upsert,
            row_key: r12_a.row_key.clone(),
            deal_uuid: "deal_1".to_owned(),
            invoice_id: r12_a.invoice_id.clone(),
            currency: CurrencyCode::RUB,
            settlement_version: "r12".to_owned(),
            body_digest: compute_event_body_digest(
                SubscriptionChangeOp::Upsert,
                &r12_a.row_key,
                "r12",
                Some(&r12_a),
            )
            .expect("digest"),
            row: Some(r12_a),
            batch_id: Some("sbt_2".to_owned()),
            is_idempotent_replay: false,
        };
        let e13 = SubscriptionChangeEvent {
            event_id: "evt_r13_0002".to_owned(),
            prev_event_id: Some("evt_r12_0001".to_owned()),
            commit_seq: 2,
            op_kind: SubscriptionChangeOp::Upsert,
            row_key: r13_a.row_key.clone(),
            deal_uuid: "deal_1".to_owned(),
            invoice_id: r13_a.invoice_id.clone(),
            currency: CurrencyCode::RUB,
            settlement_version: "r13".to_owned(),
            body_digest: compute_event_body_digest(
                SubscriptionChangeOp::Upsert,
                &r13_a.row_key,
                "r13",
                Some(&r13_a),
            )
            .expect("digest"),
            row: Some(r13_a.clone()),
            batch_id: Some("sbt_rev".to_owned()),
            is_idempotent_replay: false,
        };

        // Gap check: skipping e12 fails cleanly without ID arithmetic
        let gap = verify_event_chain(Some("evt_r11_0000"), std::slice::from_ref(&e13)).unwrap_err();
        assert_eq!(gap.code, "aifina.subscription.gap_detected");
        assert_eq!(gap.status, 409);

        // Double delivery of e13 yields 2 effects (e12 + e13), a=500k/500k, b=250k, D due=750k
        let mut replay = e13.clone();
        replay.is_idempotent_replay = true;
        let (rows, complete, totals, effects) =
            apply_tail_to_snapshot(&[r11_a.clone(), r11_b.clone()], &[e12, e13.clone(), replay])
                .expect("apply");
        assert!(complete);
        assert_eq!(effects, 2);
        assert_eq!(rows.len(), 2);
        let rub = totals.expect("totals");
        assert_eq!(rub[0].paid.minor, 500_000);
        assert_eq!(rub[0].due.minor, 750_000);

        // Conflicting body for same event_id rejected
        let mut conflict = e13.clone();
        conflict.body_digest = format!("sha256:{}", "f".repeat(64));
        let err = apply_tail_to_snapshot(&[r11_a, r11_b], &[e13.clone(), conflict]).unwrap_err();
        assert_eq!(err.code, "aifina.subscription.body_conflict");

        // Access revoked tombstone removes row and strips totals
        let tomb = SubscriptionChangeEvent {
            event_id: "evt_del_0003".to_owned(),
            prev_event_id: Some(e13.event_id),
            commit_seq: 3,
            op_kind: SubscriptionChangeOp::TombstoneAccessRevoked,
            row_key: rows[1].row_key.clone(),
            deal_uuid: "deal_1".to_owned(),
            invoice_id: rows[1].invoice_id.clone(),
            currency: CurrencyCode::RUB,
            settlement_version: "r13".to_owned(),
            body_digest: compute_event_body_digest(
                SubscriptionChangeOp::TombstoneAccessRevoked,
                &rows[1].row_key,
                "r13",
                None,
            )
            .expect("digest"),
            row: None,
            batch_id: None,
            is_idempotent_replay: false,
        };
        let (after_rev, complete_rev, totals_rev, _) =
            apply_tail_to_snapshot(&rows, &[tomb]).expect("tombstone");
        assert_eq!(after_rev.len(), 1);
        assert!(!complete_rev);
        assert!(totals_rev.is_none());
    }
}
