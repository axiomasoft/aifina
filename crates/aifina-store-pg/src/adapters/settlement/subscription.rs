//! PostgreSQL 19 consistent snapshot boundary `H` and predecessor-linked change feed
//! for deal settlement projections (`C61b`, `deal_settlement_projection_v1`).
//!
//! Strictly separated from legacy `export_cursors` / `account_62_receivables` streams.
//! Detects gaps, body conflicts, retention expiry vs history loss, assignment changes,
//! and restore generation mismatches without arithmetic on IDs or `r11`/`r12`/`r13` labels.

use aifina_bridges::sibling::settlement_v2::{
    CurrencyTotalV2, DocumentStatusV2, InvoiceRowV2, SettlementStateV2, compute_totals_by_currency,
    format_utc_rfc3339,
};
use aifina_core::{
    CurrencyCode, DocumentId, OrgId, ProblemDetails, TenantCtx, TenantId, WireMoney, jcs_sha256_hex,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, PgConnection, PgPool, Row};
use std::collections::BTreeMap;

use super::deal_reads::{DealReadParams, read_deal_snapshot_v2};
use super::{db_err, pg_err};

/// Dedicated projection stream code (never `account_62_receivables`).
pub const SUBSCRIPTION_STREAM_CODE: &str = "deal_settlement_projection_v1";
/// Contract major version string.
pub const SUBSCRIPTION_CONTRACT_VERSION: &str = "1";
/// Schema minor version string.
pub const SUBSCRIPTION_SCHEMA_VERSION: &str = "1.0";
/// Envelope kind for consistent snapshot boundary `H` pages.
pub const ENVELOPE_SNAPSHOT_PAGE: &str = "subscription_snapshot_page";
/// Envelope kind for predecessor-linked change tail pages.
pub const ENVELOPE_CHANGE_PAGE: &str = "subscription_change_page";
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

CALL axioma.install_paired_force_rls('public', 'deal_settlement_subscription', 'org_id', NULL, NULL, false, false, false);
CALL axioma.install_paired_force_rls('public', 'deal_settlement_change_log', 'org_id', NULL, NULL, true, false, false);

DROP TRIGGER IF EXISTS trg_worm_deal_settlement_change_log_upd_del ON public.deal_settlement_change_log;
CREATE TRIGGER trg_worm_deal_settlement_change_log_upd_del
    BEFORE UPDATE OR DELETE ON public.deal_settlement_change_log
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

DROP TRIGGER IF EXISTS trg_worm_deal_settlement_change_log_trunc ON public.deal_settlement_change_log;
CREATE TRIGGER trg_worm_deal_settlement_change_log_trunc
    BEFORE TRUNCATE ON public.deal_settlement_change_log
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
";

/// Installs the dedicated `deal_settlement_subscription` and `deal_settlement_change_log` tables
/// with paired `FORCE ROW LEVEL SECURITY` and append-only WORM guards on the change log.
pub async fn apply_subscription_migration(conn: &mut PgConnection) -> Result<(), ProblemDetails> {
    sqlx::raw_sql(SUBSCRIPTION_DDL)
        .execute(&mut *conn)
        .await
        .map_err(pg_err)?;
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

/// Wire projection row matching `$defs/projectionRow` in `deal-settlement-subscription.v1.schema.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionProjectionRow {
    /// Composite projection row key (`<orgId>:<dealUuid>:<invoiceId>:<currency>`).
    pub row_key: String,
    /// Bound external deal UUIDv7.
    pub deal_uuid: String,
    /// Local document identifier.
    pub invoice_id: DocumentId,
    /// Verified ISO 4217 currency code.
    pub currency: CurrencyCode,
    /// Document lifecycle status (separate from settlement state).
    pub document_status: DocumentStatusV2,
    /// Settlement lifecycle state.
    pub settlement_state: SettlementStateV2,
    /// Positive document revision string (`^[1-9][0-9]*$`).
    pub document_revision: String,
    /// Informational settlement version label (`^r[0-9]+$`).
    pub settlement_version: String,
    /// Total gross amount (decimal minor string + currency).
    pub total_gross: WireMoney,
    /// Confirmed net paid amount (decimal minor string + currency).
    pub paid: WireMoney,
    /// Remaining due amount (decimal minor string + currency).
    pub due: WireMoney,
    /// True iff an RSBU `AR_INVOICE` open item exists for this document.
    pub open_item_present: bool,
    /// True iff at least one confirmed movement exists for this open item.
    pub history_available: bool,
    /// Explicit discrepancy marker when reconciliation is required or open item is missing.
    pub discrepancy_code: Option<String>,
}

impl SubscriptionProjectionRow {
    /// Projects a v2 invoice row into the strict subscription v1 wire shape.
    #[must_use]
    pub fn from_invoice_row_v2(deal_uuid: &str, row: &InvoiceRowV2) -> Self {
        Self {
            row_key: row.row_key.clone(),
            deal_uuid: deal_uuid.to_owned(),
            invoice_id: row.invoice_id.clone(),
            currency: row.currency,
            document_status: row.document_status,
            settlement_state: row.settlement_state,
            document_revision: row.document_revision.clone(),
            settlement_version: row.settlement_version.clone(),
            total_gross: row.total_gross,
            paid: row.paid,
            due: row.due,
            open_item_present: row.open_item_present,
            history_available: row.history_available,
            discrepancy_code: row.discrepancy_code.clone(),
        }
    }

    fn to_invoice_row_v2(&self) -> InvoiceRowV2 {
        InvoiceRowV2 {
            row_key: self.row_key.clone(),
            invoice_id: self.invoice_id.clone(),
            number: String::new(),
            date: String::new(),
            currency: self.currency,
            document_status: self.document_status,
            settlement_state: self.settlement_state,
            document_revision: self.document_revision.clone(),
            settlement_version: self.settlement_version.clone(),
            snapshot: String::new(),
            total_gross: self.total_gross,
            paid: self.paid,
            due: self.due,
            open_item_present: self.open_item_present,
            history_available: self.history_available,
            discrepancy_code: self.discrepancy_code.clone(),
            allowed_actions: Vec::new(),
        }
    }
}

/// One committed predecessor-linked change event matching `$defs/changeEvent`.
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
    pub row: Option<SubscriptionProjectionRow>,
    /// 1-based page index inside the delivery sequence.
    pub page_index: u32,
    /// Total page count for this event delivery.
    pub page_count: u32,
    /// True when this delivery is an identical idempotent replay.
    pub is_idempotent_replay: bool,
}

/// Opaque cursor bound to subscription ownership, assignment epoch, and restore generations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionCursor {
    /// Owning organization identifier.
    #[serde(rename = "o")]
    pub org_id: String,
    /// Unique subscription identifier.
    #[serde(rename = "s")]
    pub subscription_id: String,
    /// Bound subscription version.
    #[serde(rename = "sv")]
    pub subscription_version: u64,
    /// Bound projection stream code.
    #[serde(rename = "sc")]
    pub stream_code: String,
    /// Bound deal UUIDv7.
    #[serde(rename = "d")]
    pub deal_uuid: String,
    /// Bound authorized role identifier.
    #[serde(rename = "r")]
    pub role_id: String,
    /// Bound direction scope string.
    #[serde(rename = "ds")]
    pub direction_scope: String,
    /// Bound external identity namespace.
    #[serde(rename = "es")]
    pub external_system: String,
    /// Bound local policy epoch.
    #[serde(rename = "pe")]
    pub policy_epoch: u64,
    /// Bound permission version.
    #[serde(rename = "pv")]
    pub permission_version: u64,
    /// Bound company link mapping version.
    #[serde(rename = "mv")]
    pub mapping_version: u64,
    /// Bound placement assignment epoch.
    #[serde(rename = "ae")]
    pub assignment_epoch: u64,
    /// Bound immutable origin lineage ID.
    #[serde(rename = "ol")]
    pub origin_lineage_id: String,
    /// Bound active lineage ID.
    #[serde(rename = "l")]
    pub lineage_id: String,
    /// Bound database writer epoch.
    #[serde(rename = "we")]
    pub db_writer_epoch: u64,
    /// Bound consumer restore generation.
    #[serde(rename = "cg")]
    pub consumer_restore_generation: u64,
    /// Last consumed commit sequence.
    #[serde(rename = "cs")]
    pub commit_seq: u64,
    /// Last consumed event ID for predecessor continuity check.
    #[serde(rename = "le")]
    pub last_event_id: Option<String>,
    /// Tie-breaker invoice ID at `commit_seq`.
    #[serde(rename = "tb")]
    pub tie_breaker_id: String,
    /// PostgreSQL WAL LSN captured at `commit_seq`.
    #[serde(rename = "w")]
    pub wal_lsn: String,
    /// PostgreSQL `pg_current_snapshot()` token captured at `commit_seq`.
    #[serde(rename = "tx")]
    pub snapshot_tx_id: String,
    /// Integrity tag over all cursor fields.
    #[serde(rename = "t")]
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
            self.wal_lsn.as_str(),
            self.snapshot_tx_id.as_str(),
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

    /// Encodes and integrity-tags the cursor as base64url (compact to stay within schema `maxLength: 1024`).
    #[must_use]
    pub fn encode(&self) -> String {
        let mut stamped = self.clone();
        stamped.tag = stamped.compute_tag();
        let bytes = serde_json::to_vec(&stamped).unwrap_or_default();
        URL_SAFE_NO_PAD.encode(bytes)
    }

    /// Decodes and integrity-verifies a base64url-encoded cursor token.
    pub fn decode(token: &str) -> Result<Self, ProblemDetails> {
        if token.is_empty() || token.len() > 2048 {
            return Err(sub_problem(
                "aifina.subscription.stale_cursor",
                409,
                "Malformed subscription cursor; resnapshot from confirmed position.",
            ));
        }
        let bytes = URL_SAFE_NO_PAD.decode(token.as_bytes()).map_err(|_| {
            sub_problem(
                "aifina.subscription.stale_cursor",
                409,
                "Invalid subscription cursor encoding; resnapshot from confirmed position.",
            )
        })?;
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

/// Consistent snapshot envelope captured at boundary `H` matching `subscription_snapshot_page`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionSnapshotPage {
    /// Contract major version (`"1"`).
    pub contract_version: String,
    /// Schema minor version (`"1.0"`).
    pub schema_version: String,
    /// Always `"subscription_snapshot_page"`.
    pub envelope_kind: String,
    /// Dedicated projection stream code.
    pub stream_code: String,
    /// Always `true`: excluded from legacy `export_cursors`.
    pub legacy_export_cursors_excluded: bool,
    /// Owning tenant identifier.
    pub tenant_id: TenantId,
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// Trusted external identity namespace.
    pub external_system: String,
    /// Authorized role identifier.
    pub role: String,
    /// Authorized direction scope string.
    pub direction_scope: String,
    /// Subscription identifier.
    pub subscription_id: String,
    /// Monotonic subscription version.
    pub subscription_version: u64,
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
    /// Minimum compatible reader version (`major.minor`).
    pub min_reader_version: String,
    /// Echoed caller reader version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reader_version: Option<String>,
    /// Deterministic snapshot token.
    pub snapshot_token: String,
    /// Snapshot boundary watermark `H`.
    pub watermark: SnapshotWatermark,
    /// Informational settlement version label (`rN`).
    pub settlement_version: String,
    /// Source UTC timestamp (RFC 3339).
    pub source_time_utc: String,
    /// True when the snapshot is complete with zero discrepancies.
    pub complete: bool,
    /// Per-currency aggregate totals (`None` whenever `complete == false`).
    pub totals_by_currency: Option<Vec<CurrencyTotalV2>>,
    /// Visible invoice settlement rows at boundary `H`.
    pub rows: Vec<SubscriptionProjectionRow>,
    /// Opaque continuation cursor bound to watermark `H`.
    pub next_page_cursor: Option<String>,
}

/// Change tail page returned strictly after a validated cursor boundary matching `subscription_change_page`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscriptionChangePage {
    /// Contract major version (`"1"`).
    pub contract_version: String,
    /// Schema minor version (`"1.0"`).
    pub schema_version: String,
    /// Always `"subscription_change_page"`.
    pub envelope_kind: String,
    /// Dedicated projection stream code.
    pub stream_code: String,
    /// Always `true`: excluded from legacy `export_cursors`.
    pub legacy_export_cursors_excluded: bool,
    /// Owning tenant identifier.
    pub tenant_id: TenantId,
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// Trusted external identity namespace.
    pub external_system: String,
    /// Authorized role identifier.
    pub role: String,
    /// Authorized direction scope string.
    pub direction_scope: String,
    /// Subscription identifier.
    pub subscription_id: String,
    /// Monotonic subscription version.
    pub subscription_version: u64,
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
    /// Minimum compatible reader version (`major.minor`).
    pub min_reader_version: String,
    /// Echoed caller reader version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reader_version: Option<String>,
    /// Starting exclusive watermark of this page.
    pub from_watermark: SnapshotWatermark,
    /// Ending inclusive watermark of this page.
    pub to_watermark: SnapshotWatermark,
    /// Explicitly `Some(false)` when access-revocation tombstones clear totals.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub complete: Option<bool>,
    /// Explicitly `Some(None)` (`null`) when `complete == Some(false)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub totals_by_currency: Option<Option<Vec<CurrencyTotalV2>>>,
    /// Predecessor-linked ordered change events.
    pub events: Vec<SubscriptionChangeEvent>,
    /// Opaque continuation cursor at `to_watermark`.
    pub next_cursor: Option<String>,
    /// True when additional committed events follow.
    pub has_more: bool,
    /// Whether the subscription remains active.
    pub subscription_active: bool,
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
    row: Option<&SubscriptionProjectionRow>,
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
#[expect(
    clippy::too_many_arguments,
    reason = "maps 1:1 to deal_settlement_change_log columns plus optional batch deduplication key"
)]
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
    row: Option<&SubscriptionProjectionRow>,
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
    if sub.deal_uuid != params.deal_uuid || sub.external_system != params.external_system {
        return Err(sub_problem(
            "aifina.subscription.stale_cursor",
            409,
            "Subscription dealUuid or externalSystem does not match requested scope.",
        ));
    }
    if sub.mapping_version != params.mapping_version {
        return Err(sub_problem(
            "aifina.subscription.generation_mismatch",
            409,
            "Subscription mappingVersion does not match verified F1 binding.",
        ));
    }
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
        wal_lsn: wal_lsn.clone(),
        snapshot_tx_id: snapshot_tx_id.clone(),
        tag: String::new(),
    };
    let rows = snap
        .items
        .iter()
        .map(|r| SubscriptionProjectionRow::from_invoice_row_v2(&params.deal_uuid, r))
        .collect();
    Ok(SubscriptionSnapshotPage {
        contract_version: SUBSCRIPTION_CONTRACT_VERSION.to_owned(),
        schema_version: SUBSCRIPTION_SCHEMA_VERSION.to_owned(),
        envelope_kind: ENVELOPE_SNAPSHOT_PAGE.to_owned(),
        stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
        legacy_export_cursors_excluded: true,
        tenant_id: ctx.tenant_id.clone(),
        org_id: ctx.org_id.clone(),
        external_system: sub.external_system,
        role: sub.role_id,
        direction_scope: sub.direction_scope,
        subscription_id: sub.subscription_id,
        subscription_version: sub.subscription_version,
        policy_epoch: sub.policy_epoch,
        permission_version: sub.permission_version,
        mapping_version: sub.mapping_version,
        assignment_epoch: sub.assignment_epoch,
        source_generation: sub.source_generation,
        consumer_generation: sub.consumer_generation,
        min_reader_version: sub.min_reader_version,
        reader_version: Some(reader_version.to_owned()),
        snapshot_token: snap.snapshot,
        watermark: SnapshotWatermark {
            commit_seq,
            tie_breaker_id,
            wal_lsn,
            snapshot_tx_id,
        },
        settlement_version: snap.settlement_version,
        source_time_utc: format_utc_rfc3339(params.source_ms),
        complete: snap.complete,
        totals_by_currency: snap.totals_by_currency,
        rows,
        next_page_cursor: Some(cursor.encode()),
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
    if cursor.org_id != ctx.org_id.as_str() {
        return Err(sub_problem(
            "aifina.subscription.stale_cursor",
            409,
            "Cursor orgId does not match caller organization.",
        ));
    }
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
    if cursor.org_id != sub.org_id
        || cursor.deal_uuid != sub.deal_uuid
        || cursor.role_id != sub.role_id
        || cursor.direction_scope != sub.direction_scope
        || cursor.external_system != sub.external_system
        || cursor.policy_epoch != sub.policy_epoch
    {
        return Err(sub_problem(
            "aifina.subscription.stale_cursor",
            409,
            "Cursor scope or policyEpoch no longer matches active subscription; resnapshot required.",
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
                body_digest, payload_json::text AS payload_text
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
    let mut has_revoked_tombstone = false;
    for r in rows.into_iter().take(take_n) {
        let payload: Option<String> = r.try_get("payload_text").map_err(db_err)?;
        let row: Option<SubscriptionProjectionRow> = payload
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(db_err)?;
        let op_kind =
            SubscriptionChangeOp::parse(&r.try_get::<String, _>("op_kind").map_err(db_err)?)?;
        if op_kind == SubscriptionChangeOp::TombstoneAccessRevoked {
            has_revoked_tombstone = true;
        }
        events.push(SubscriptionChangeEvent {
            event_id: r.try_get("event_id").map_err(db_err)?,
            prev_event_id: r.try_get("prev_event_id").map_err(db_err)?,
            commit_seq: u64::try_from(r.try_get::<i64, _>("commit_seq").map_err(db_err)?)
                .map_err(db_err)?,
            op_kind,
            row_key: r.try_get("row_key").map_err(db_err)?,
            deal_uuid: r.try_get("deal_uuid").map_err(db_err)?,
            invoice_id: DocumentId::parse(&r.try_get::<String, _>("invoice_id").map_err(db_err)?)
                .map_err(db_err)?,
            currency: CurrencyCode::parse(&r.try_get::<String, _>("currency").map_err(db_err)?)
                .map_err(db_err)?,
            settlement_version: r.try_get("settlement_version").map_err(db_err)?,
            body_digest: r.try_get("body_digest").map_err(db_err)?,
            row,
            page_index: 1,
            page_count: 1,
            is_idempotent_replay: false,
        });
    }
    verify_event_chain(cursor.last_event_id.as_deref(), &events)?;

    let from_watermark = SnapshotWatermark {
        commit_seq: cursor.commit_seq,
        tie_breaker_id: cursor.tie_breaker_id.clone(),
        wal_lsn: cursor.wal_lsn.clone(),
        snapshot_tx_id: cursor.snapshot_tx_id.clone(),
    };
    let to_watermark = if let Some(last) = events.last() {
        let wm = sqlx::query(
            "SELECT
                CASE WHEN pg_is_in_recovery()
                     THEN pg_last_wal_replay_lsn()
                     ELSE pg_current_wal_lsn()
                END::text AS wal_lsn,
                pg_current_snapshot()::text AS snap_tx",
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(pg_err)?;
        SnapshotWatermark {
            commit_seq: last.commit_seq,
            tie_breaker_id: last.invoice_id.as_str().to_owned(),
            wal_lsn: wm.try_get("wal_lsn").map_err(db_err)?,
            snapshot_tx_id: wm.try_get("snap_tx").map_err(db_err)?,
        }
    } else {
        from_watermark.clone()
    };
    let mut next_cursor = cursor.clone();
    next_cursor.commit_seq = to_watermark.commit_seq;
    next_cursor.tie_breaker_id = to_watermark.tie_breaker_id.clone();
    next_cursor.wal_lsn = to_watermark.wal_lsn.clone();
    next_cursor.snapshot_tx_id = to_watermark.snapshot_tx_id.clone();
    if let Some(last) = events.last() {
        next_cursor.last_event_id = Some(last.event_id.clone());
    }
    Ok(SubscriptionChangePage {
        contract_version: SUBSCRIPTION_CONTRACT_VERSION.to_owned(),
        schema_version: SUBSCRIPTION_SCHEMA_VERSION.to_owned(),
        envelope_kind: ENVELOPE_CHANGE_PAGE.to_owned(),
        stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
        legacy_export_cursors_excluded: true,
        tenant_id: ctx.tenant_id.clone(),
        org_id: ctx.org_id.clone(),
        external_system: sub.external_system,
        role: sub.role_id,
        direction_scope: sub.direction_scope,
        subscription_id: sub.subscription_id,
        subscription_version: sub.subscription_version,
        policy_epoch: sub.policy_epoch,
        permission_version: sub.permission_version,
        mapping_version: sub.mapping_version,
        assignment_epoch: sub.assignment_epoch,
        source_generation: sub.source_generation,
        consumer_generation: sub.consumer_generation,
        min_reader_version: sub.min_reader_version,
        reader_version: Some(reader_version.to_owned()),
        from_watermark,
        to_watermark,
        complete: has_revoked_tombstone.then_some(false),
        totals_by_currency: has_revoked_tombstone.then_some(None),
        events,
        next_cursor: Some(next_cursor.encode()),
        has_more,
        subscription_active: sub.active,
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
        let next_cursor = snap.next_page_cursor.clone();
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
        let req_consumer_gen = filters["consumerRestoreGeneration"]
            .as_u64()
            .filter(|&v| v > 0)
            .ok_or_else(|| {
                sub_problem(
                    "aifina.subscription.generation_mismatch",
                    422,
                    "missing consumerRestoreGeneration",
                )
            })?;
        let req_assign = filters["assignmentEpoch"]
            .as_u64()
            .filter(|&v| v > 0)
            .ok_or_else(|| {
                sub_problem(
                    "aifina.subscription.assignment_changed",
                    422,
                    "missing assignmentEpoch",
                )
            })?;
        let req_mapping = filters["mappingVersion"]
            .as_u64()
            .filter(|&v| v > 0)
            .ok_or_else(|| {
                sub_problem(
                    "aifina.subscription.generation_mismatch",
                    422,
                    "missing mappingVersion",
                )
            })?;
        let req_ext_sys = filters["externalSystem"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                sub_problem(
                    "aifina.subscription.stale_cursor",
                    422,
                    "missing externalSystem",
                )
            })?;
        let limit = filters["limit"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(MAX_CHANGE_PAGE_LIMIT);
        let page =
            read_change_tail_after_h(conn, ctx, stream_code, reader_version, cursor_tok, limit)
                .await?;
        if req_consumer_gen != page.consumer_generation.restore_generation {
            return Err(sub_problem(
                "aifina.subscription.generation_mismatch",
                409,
                "Caller consumerRestoreGeneration does not match active subscription generation.",
            ));
        }
        if req_assign != page.assignment_epoch {
            return Err(sub_problem(
                "aifina.subscription.assignment_changed",
                409,
                "Caller assignmentEpoch does not match active subscription assignment.",
            ));
        }
        if req_mapping != page.mapping_version {
            return Err(sub_problem(
                "aifina.subscription.generation_mismatch",
                409,
                "Caller mappingVersion does not match active subscription mapping.",
            ));
        }
        if req_ext_sys != page.external_system {
            return Err(sub_problem(
                "aifina.subscription.stale_cursor",
                409,
                "Caller externalSystem does not match active subscription namespace.",
            ));
        }
        let next_cursor = page.next_cursor.clone();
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
pub type TailApplyResult = (
    Vec<SubscriptionProjectionRow>,
    bool,
    Option<Vec<CurrencyTotalV2>>,
    u64,
);

/// Applies a verified change tail to a snapshot copy, deduplicating identical replays and
/// rejecting conflicting bodies for the same `event_id`.
///
/// Returns `(rows, complete, totals_by_currency, effect_count)`.
pub fn apply_tail_to_snapshot(
    base_rows: &[SubscriptionProjectionRow],
    events: &[SubscriptionChangeEvent],
) -> Result<TailApplyResult, ProblemDetails> {
    let mut by_key: BTreeMap<String, SubscriptionProjectionRow> = base_rows
        .iter()
        .cloned()
        .map(|r| (r.row_key.clone(), r))
        .collect();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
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
    let rows: Vec<SubscriptionProjectionRow> = by_key.into_values().collect();
    let invoice_rows: Vec<InvoiceRowV2> = rows
        .iter()
        .map(SubscriptionProjectionRow::to_invoice_row_v2)
        .collect();
    let totals = if revoked {
        None
    } else {
        compute_totals_by_currency(&invoice_rows)
    };
    let complete = !revoked && totals.is_some();
    Ok((rows, complete, totals, effects))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId};

    const TEST_ORG: &str = "org_01J00000000000000000000001";
    const TEST_TENANT: &str = "ten_01J00000000000000000000001";
    const TEST_DEAL: &str = "01940000-0000-7000-8000-000000000012";
    const TEST_SUB: &str = "sub_01J9Z8K4M2N6P8Q0R2S4T6V001";

    fn sample_row(id: &str, paid: i64, due: i64, version: &str) -> SubscriptionProjectionRow {
        let rub = CurrencyCode::RUB;
        SubscriptionProjectionRow {
            row_key: format!("{TEST_ORG}:{TEST_DEAL}:{id}:RUB"),
            deal_uuid: TEST_DEAL.to_owned(),
            invoice_id: DocumentId::parse(id).expect("doc id"),
            currency: rub,
            document_status: DocumentStatusV2::Posted,
            settlement_state: if paid == 0 {
                SettlementStateV2::Unpaid
            } else {
                SettlementStateV2::Partial
            },
            document_revision: "1".to_owned(),
            settlement_version: version.to_owned(),
            total_gross: WireMoney::new(paid + due, rub),
            paid: WireMoney::new(paid, rub),
            due: WireMoney::new(due, rub),
            open_item_present: true,
            history_available: paid > 0,
            discrepancy_code: None,
        }
    }

    fn schema_validator() -> jsonschema::Validator {
        let raw = include_str!(
            "../../../../../contracts/schemas/deal-settlement-subscription.v1.schema.json"
        );
        let schema: serde_json::Value = serde_json::from_str(raw).expect("valid schema json");
        jsonschema::draft202012::new(&schema).expect("draft 2020-12 validator")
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
    fn z303_chain_replay_conflict_access_revoked_and_draft202012_wire_schema() {
        let doc_a = "doc_01J9Z8K4M2N6P8Q0R2S4T6V183";
        let doc_b = "doc_01J9Z8K4M2N6P8Q0R2S4T6V184";
        let r11_a = sample_row(doc_a, 400_000, 600_000, "r11");
        let r11_b = sample_row(doc_b, 0, 250_000, "r11");
        let r12_a = sample_row(doc_a, 700_000, 300_000, "r12");
        let r13_a = sample_row(doc_a, 500_000, 500_000, "r13");

        let e12 = SubscriptionChangeEvent {
            event_id: "evt_r12_0001".to_owned(),
            prev_event_id: None,
            commit_seq: 1,
            op_kind: SubscriptionChangeOp::Upsert,
            row_key: r12_a.row_key.clone(),
            deal_uuid: TEST_DEAL.to_owned(),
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
            page_index: 1,
            page_count: 1,
            is_idempotent_replay: false,
        };
        let e13 = SubscriptionChangeEvent {
            event_id: "evt_r13_0002".to_owned(),
            prev_event_id: Some("evt_r12_0001".to_owned()),
            commit_seq: 2,
            op_kind: SubscriptionChangeOp::Upsert,
            row_key: r13_a.row_key.clone(),
            deal_uuid: TEST_DEAL.to_owned(),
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
            row: Some(r13_a),
            page_index: 1,
            page_count: 1,
            is_idempotent_replay: false,
        };

        // Gap check: skipping e12 fails cleanly without ID arithmetic
        let gap = verify_event_chain(Some("evt_r11_0000"), std::slice::from_ref(&e13)).unwrap_err();
        assert_eq!(gap.code, "aifina.subscription.gap_detected");
        assert_eq!(gap.status, 409);

        // Double delivery of e13 yields 2 effects (e12 + e13), a=500k/500k, b=250k, D due=750k
        let mut replay = e13.clone();
        replay.is_idempotent_replay = true;
        let (rows, complete, totals, effects) = apply_tail_to_snapshot(
            &[r11_a.clone(), r11_b.clone()],
            &[e12.clone(), e13.clone(), replay.clone()],
        )
        .expect("apply");
        assert!(complete);
        assert_eq!(effects, 2);
        assert_eq!(rows.len(), 2);
        let rub = totals.expect("totals");
        assert_eq!(rub[0].paid.minor, 500_000);
        assert_eq!(rub[0].due.minor, 750_000);

        // Validate both wire envelopes directly against the C61a Draft 2020-12 schema
        let ctx = TenantCtx {
            tenant_id: TenantId::parse(TEST_TENANT).expect("ten"),
            org_id: OrgId::parse(TEST_ORG).expect("org"),
            actor_id: ActorId::parse("usr_01J00000000000000000000001").expect("usr"),
            actor_kind: ActorKind::Human,
            session_id: SessionId::parse("ses_01J00000000000000000000001").expect("ses"),
            active_role_id: "sales_manager".to_owned(),
            policy_epoch: 3,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "dir_01J00000000000000000000001".to_owned(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let cursor = SubscriptionCursor {
            org_id: TEST_ORG.to_owned(),
            subscription_id: TEST_SUB.to_owned(),
            subscription_version: 1,
            stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
            deal_uuid: TEST_DEAL.to_owned(),
            role_id: "sales_manager".to_owned(),
            direction_scope: "dir_01J00000000000000000000001".to_owned(),
            external_system: "EXT_DEALS".to_owned(),
            policy_epoch: 3,
            permission_version: 3,
            mapping_version: 3,
            assignment_epoch: 7,
            origin_lineage_id: "lin_origin_001".to_owned(),
            lineage_id: "lin_gen_001".to_owned(),
            db_writer_epoch: 1,
            consumer_restore_generation: 1,
            commit_seq: 0,
            last_event_id: None,
            tie_breaker_id: doc_b.to_owned(),
            wal_lsn: "0/1A000100".to_owned(),
            snapshot_tx_id: "1042:1042:".to_owned(),
            tag: String::new(),
        };
        let encoded_cursor = cursor.encode();
        assert!(
            encoded_cursor.len() <= 1024,
            "cursor len {}",
            encoded_cursor.len()
        );
        let decoded = SubscriptionCursor::decode(&encoded_cursor).expect("decode cursor");
        assert_eq!(decoded.deal_uuid, TEST_DEAL);
        let src_gen = SourceGenerationStamp {
            origin_lineage_id: "lin_origin_001".to_owned(),
            lineage_id: "lin_gen_001".to_owned(),
            db_writer_epoch: 1,
            outside_rollback_snapshot: true,
        };
        let con_gen = ConsumerGenerationStamp {
            restore_generation: 1,
            outside_rollback_snapshot: true,
        };
        let wm0 = SnapshotWatermark {
            commit_seq: 0,
            tie_breaker_id: doc_b.to_owned(),
            wal_lsn: "0/1A000100".to_owned(),
            snapshot_tx_id: "1042:1042:".to_owned(),
        };
        let wm2 = SnapshotWatermark {
            commit_seq: 2,
            tie_breaker_id: doc_a.to_owned(),
            wal_lsn: "0/1A000480".to_owned(),
            snapshot_tx_id: "1055:1055:".to_owned(),
        };
        let snap_page = SubscriptionSnapshotPage {
            contract_version: SUBSCRIPTION_CONTRACT_VERSION.to_owned(),
            schema_version: SUBSCRIPTION_SCHEMA_VERSION.to_owned(),
            envelope_kind: ENVELOPE_SNAPSHOT_PAGE.to_owned(),
            stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
            legacy_export_cursors_excluded: true,
            tenant_id: ctx.tenant_id.clone(),
            org_id: ctx.org_id.clone(),
            external_system: "EXT_DEALS".to_owned(),
            role: "sales_manager".to_owned(),
            direction_scope: "dir_01J00000000000000000000001".to_owned(),
            subscription_id: TEST_SUB.to_owned(),
            subscription_version: 1,
            policy_epoch: 3,
            permission_version: 3,
            mapping_version: 3,
            assignment_epoch: 7,
            source_generation: src_gen.clone(),
            consumer_generation: con_gen.clone(),
            min_reader_version: "1.0".to_owned(),
            reader_version: Some("1.0".to_owned()),
            snapshot_token: "snap_r11_0123456789abcdef".to_owned(),
            watermark: wm0.clone(),
            settlement_version: "r11".to_owned(),
            source_time_utc: "2026-12-16T09:00:00Z".to_owned(),
            complete: true,
            totals_by_currency: Some(rub),
            rows: vec![r11_a.clone(), r11_b.clone()],
            next_page_cursor: Some(encoded_cursor.clone()),
        };
        let chg_page = SubscriptionChangePage {
            contract_version: SUBSCRIPTION_CONTRACT_VERSION.to_owned(),
            schema_version: SUBSCRIPTION_SCHEMA_VERSION.to_owned(),
            envelope_kind: ENVELOPE_CHANGE_PAGE.to_owned(),
            stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
            legacy_export_cursors_excluded: true,
            tenant_id: ctx.tenant_id,
            org_id: ctx.org_id,
            external_system: "EXT_DEALS".to_owned(),
            role: "sales_manager".to_owned(),
            direction_scope: "dir_01J00000000000000000000001".to_owned(),
            subscription_id: TEST_SUB.to_owned(),
            subscription_version: 1,
            policy_epoch: 3,
            permission_version: 3,
            mapping_version: 3,
            assignment_epoch: 7,
            source_generation: src_gen,
            consumer_generation: con_gen,
            min_reader_version: "1.0".to_owned(),
            reader_version: Some("1.0".to_owned()),
            from_watermark: wm0,
            to_watermark: wm2,
            complete: None,
            totals_by_currency: None,
            events: vec![e12, e13.clone(), replay],
            next_cursor: Some(encoded_cursor),
            has_more: false,
            subscription_active: true,
        };
        let validator = schema_validator();
        let snap_json = serde_json::to_value(&snap_page).expect("snap json");
        let chg_json = serde_json::to_value(&chg_page).expect("chg json");
        if let Err(err) = validator.validate(&snap_json) {
            panic!("SubscriptionSnapshotPage violated C61a schema: {err}");
        }
        if let Err(err) = validator.validate(&chg_json) {
            panic!("SubscriptionChangePage violated C61a schema: {err}");
        }

        // Conflicting body for same event_id rejected
        let mut conflict = e13.clone();
        conflict.body_digest = format!("sha256:{}", "f".repeat(64));
        let err = apply_tail_to_snapshot(&[r11_a, r11_b], &[e13.clone(), conflict]).unwrap_err();
        assert_eq!(err.code, "aifina.subscription.body_conflict");

        // Access revoked tombstone removes row and strips totals (and validates against schema)
        let tomb = SubscriptionChangeEvent {
            event_id: "evt_del_0003".to_owned(),
            prev_event_id: Some(e13.event_id),
            commit_seq: 3,
            op_kind: SubscriptionChangeOp::TombstoneAccessRevoked,
            row_key: rows[1].row_key.clone(),
            deal_uuid: TEST_DEAL.to_owned(),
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
            page_index: 1,
            page_count: 1,
            is_idempotent_replay: false,
        };
        let mut tomb_page = chg_page;
        tomb_page.complete = Some(false);
        tomb_page.totals_by_currency = Some(None);
        tomb_page.events = vec![tomb.clone()];
        let tomb_json = serde_json::to_value(&tomb_page).expect("tomb json");
        if let Err(err) = validator.validate(&tomb_json) {
            panic!("Tombstone SubscriptionChangePage violated C61a schema: {err}");
        }
        let (after_rev, complete_rev, totals_rev, _) =
            apply_tail_to_snapshot(&rows, &[tomb]).expect("tombstone");
        assert_eq!(after_rev.len(), 1);
        assert!(!complete_rev);
        assert!(totals_rev.is_none());
    }
}
