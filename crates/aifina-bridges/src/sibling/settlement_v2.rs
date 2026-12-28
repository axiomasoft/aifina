//! Settlement snapshot and movement history v2 contract (`urn:flexcrm:crm:aifina.settlement_snapshot.v2`).
//!
//! Shared between PostgreSQL readers (`aifina-store-pg`) and the read-only HTTP seams (`aifina-api`).
//! Separates `documentStatus` from `settlementState`, distinguishes absent open items from confirmed
//! zero, binds opaque pagination cursors to full scope/version/snapshot, and forbids totals when
//! incomplete or cross-currency.

use std::collections::BTreeMap;

use aifina_core::{CurrencyCode, DocumentId, OrgId, PrefixedUlid, ProblemDetails, WireMoney};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::deal::{F1_MAX_PAGE_LIMIT, invalid, snapshot_stale};

/// SemanticQuery view key for deal settlement snapshot v2 (`C56a`, `C56c`).
pub const SETTLEMENT_SNAPSHOT_V2_VIEW: &str = "sibling.deal.settlement_snapshot_v2";
/// SemanticQuery view key for invoice movement history v2 (`C56b`, `C56c`).
pub const SETTLEMENT_HISTORY_V2_VIEW: &str = "sibling.deal.settlement_history_v2";
/// SemanticQuery view key for bounded multi-deal settlement snapshot batch v2 (`C59a`).
pub const SETTLEMENT_BATCH_SNAPSHOT_V2_VIEW: &str = "sibling.deal.settlement_batch_snapshot_v2";
/// SemanticQuery view key for subscription snapshot boundary `H` (`C61b`/`C61c`).
pub const SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW: &str =
    "sibling.deal.settlement_subscription_snapshot_v1";
/// SemanticQuery view key for active subscription change tail (`C61b`/`C61c`).
pub const SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW: &str =
    "sibling.deal.settlement_subscription_changes_v1";

/// Contract `kind` discriminant for snapshot responses.
pub const KIND_SNAPSHOT_V2: &str = "settlement.snapshot.v2";
/// Contract `kind` discriminant for bounded batch snapshot responses (`C59a`).
pub const KIND_BATCH_SNAPSHOT_V2: &str = "settlement.batch_snapshot.v2";
/// Contract `kind` discriminant for movement history responses.
pub const KIND_HISTORY_V2: &str = "settlement.history.v2";
/// Contract `kind` discriminant for problem responses.
pub const KIND_PROBLEM_V2: &str = "settlement.problem.v2";
/// Contract schema version (`2.0`).
pub const SETTLEMENT_SCHEMA_VERSION_V2: &str = "2.0";
/// Contract major marker (`v2`).
pub const SETTLEMENT_CONTRACT_VERSION_V2: &str = "v2";
/// Maximum page size allowed on v2 snapshot and history endpoints.
pub const MAX_SNAPSHOT_V2_PAGE_LIMIT: u32 = F1_MAX_PAGE_LIMIT;
/// Maximum number of target deals accepted in one bounded batch request (`C59a`).
pub const MAX_BATCH_DEAL_LIMIT: u32 = F1_MAX_PAGE_LIMIT;

/// Machine code for currency mismatch conflicts (`409`).
pub const CONFLICT_CURRENCY_MISMATCH_CODE: &str = "aifina.conflict.currency_mismatch";
/// Machine code for repeated pagination cursors (`409`).
pub const CONFLICT_REPEATED_CURSOR_CODE: &str = "aifina.conflict.repeated_cursor";

/// Closed allowlist of read-only actions permitted in settlement snapshot v2.
pub const ALLOWED_READ_ONLY_ACTIONS_V2: &[&str] = &["view", "open", "pdf", "history"];

/// Document lifecycle status exposed by v2 (strictly separated from `SettlementState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DocumentStatusV2 {
    /// Draft document.
    Draft,
    /// Posted document.
    Posted,
    /// Cancelled / reversed / superseded document.
    Cancelled,
}

impl DocumentStatusV2 {
    /// Maps a stored `doc_header.status` string to the closed v2 document status enum.
    pub fn parse_header_status(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "DRAFT" => Ok(Self::Draft),
            "POSTED" => Ok(Self::Posted),
            "CANCELLED" | "REVERSED" | "SUPERSEDED_BY_ADJUSTMENT" => Ok(Self::Cancelled),
            other => Err(invalid(format!("unsupported document status '{other}'"))),
        }
    }
}

/// Settlement lifecycle state exposed by v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SettlementStateV2 {
    /// Open item exists with zero confirmed net paid.
    Unpaid,
    /// Open item exists with `0 < paid < totalGross`.
    Partial,
    /// Open item exists with `paid == totalGross`.
    Paid,
    /// Overpayment, negative net paid, broken reversal link, currency mismatch, or overflow.
    ReconciliationRequired,
    /// No RSBU `AR_INVOICE` open item exists for the document (never coerced to confirmed zero).
    NoOpenItem,
    /// Awaiting confirmation at source.
    PendingConfirmation,
    /// Disputed balance awaiting manual resolution.
    Disputed,
}

/// Confirmed settlement batch kind in history v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MovementKindV2 {
    /// Payment/advance clearing.
    Clearing,
    /// Linked reversal of a previous batch (`sign = "-"`, non-null `reversalOfBatchId`).
    Unallocation,
    /// Tripartite netting.
    TripartiteNetting,
    /// UKD adjustment.
    UkdAdjustment,
    /// Write-off.
    WriteOff,
}

impl MovementKindV2 {
    /// Parses a stored `fin_settlement_batch.batch_kind` value.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "CLEARING" => Ok(Self::Clearing),
            "UNALLOCATION" => Ok(Self::Unallocation),
            "TRIPARTITE_NETTING" => Ok(Self::TripartiteNetting),
            "UKD_ADJUSTMENT" => Ok(Self::UkdAdjustment),
            "WRITE_OFF" => Ok(Self::WriteOff),
            other => Err(invalid(format!("unsupported movement kind '{other}'"))),
        }
    }
}

/// Per-currency aggregate total emitted ONLY when `complete == true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrencyTotalV2 {
    /// ISO 4217 currency code.
    pub currency: CurrencyCode,
    /// Sum of `totalGross` in this currency.
    pub total_gross: WireMoney,
    /// Sum of confirmed `paid` in this currency.
    pub paid: WireMoney,
    /// Sum of `due` in this currency.
    pub due: WireMoney,
    /// Number of invoices aggregated in this currency.
    pub invoice_count: u64,
}

/// One invoice settlement row in `settlement.snapshot.v2`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvoiceRowV2 {
    /// Composite logical key: `<orgId>:<dealUuid>:<invoiceId>:<currency>`.
    pub row_key: String,
    /// Local document identifier (`doc_...`).
    pub invoice_id: DocumentId,
    /// Assigned document number.
    pub number: String,
    /// Accounting date (`YYYY-MM-DD`).
    pub date: String,
    /// Verified ISO 4217 currency.
    pub currency: CurrencyCode,
    /// Document lifecycle status (separate from `settlement_state`).
    pub document_status: DocumentStatusV2,
    /// Settlement lifecycle state.
    pub settlement_state: SettlementStateV2,
    /// Positive document revision string (`^[1-9][0-9]*$`).
    pub document_revision: String,
    /// Monotonic settlement version (`^r[0-9]+$`).
    pub settlement_version: String,
    /// Snapshot digest matching the envelope.
    pub snapshot: String,
    /// Total gross amount (decimal minor string + currency).
    pub total_gross: WireMoney,
    /// Confirmed net paid amount (decimal minor string + currency).
    pub paid: WireMoney,
    /// Remaining due amount (`totalGross - paid`; never silently clamped to zero).
    pub due: WireMoney,
    /// True iff an RSBU `AR_INVOICE` open item exists for this document.
    pub open_item_present: bool,
    /// True iff at least one confirmed movement exists for this open item.
    pub history_available: bool,
    /// Explicit discrepancy marker when reconciliation is required or open item is missing.
    pub discrepancy_code: Option<String>,
    /// Read-only actions allowed for this row (subset of `view`, `open`, `pdf`, `history`).
    pub allowed_actions: Vec<String>,
}

/// Authoritative v2 deal settlement snapshot response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementSnapshotV2 {
    /// Always `"settlement.snapshot.v2"`.
    pub kind: String,
    /// Always `"2.0"`.
    pub schema_version: String,
    /// Always `"v2"`.
    pub contract_version: String,
    /// Bound local organization ID.
    pub org_id: OrgId,
    /// Active role ID.
    pub role: String,
    /// Live local policy epoch (`>= 1`).
    pub policy_epoch: u64,
    /// Confirmed company mapping version (`>= 1`).
    pub mapping_version: u64,
    /// Confirmed placement assignment epoch (`>= 1`).
    pub assignment_epoch: u64,
    /// External deal UUIDv7.
    pub deal_uuid: Uuid,
    /// Deterministic snapshot token.
    pub snapshot: String,
    /// Monotonic settlement version (`^r[0-9]+$`).
    pub settlement_version: String,
    /// UTC timestamp of the source snapshot (`YYYY-MM-DDTHH:MM:SSZ`).
    pub source_time_utc: String,
    /// Age of the snapshot in seconds (`>= 0`).
    pub staleness_seconds: u64,
    /// True iff all visible rows in this deal slice were returned without truncation or discrepancies.
    pub complete: bool,
    /// Per-currency totals (strictly `None` whenever `complete == false`).
    pub totals_by_currency: Option<Vec<CurrencyTotalV2>>,
    /// Visible rows in this page (at most 50).
    pub items: Vec<InvoiceRowV2>,
    /// Opaque scope- and snapshot-bound continuation token.
    pub next_cursor: Option<String>,
}

/// Authoritative bounded batch response across up to 50 deals of one org scope (`C59a`).
///
/// Inaccessible or foreign-org targets are silently omitted (anti-oracle), and `totals_by_currency`
/// is emitted strictly when `complete == true` (all targets accessible, no hidden directions,
/// no truncated pages, and every deal snapshot individually complete).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementBatchSnapshotV2 {
    /// Always `"settlement.batch_snapshot.v2"`.
    pub kind: String,
    /// Always `"2.0"`.
    pub schema_version: String,
    /// Always `"v2"`.
    pub contract_version: String,
    /// Bound local organization ID.
    pub org_id: OrgId,
    /// Active role ID.
    pub role: String,
    /// Live local policy epoch (`>= 1`).
    pub policy_epoch: u64,
    /// Confirmed company mapping version (`>= 1`).
    pub mapping_version: u64,
    /// Confirmed placement assignment epoch (`>= 1`).
    pub assignment_epoch: u64,
    /// Deterministic batch snapshot token binding the requested set, scopes, and deal snapshots.
    pub snapshot: String,
    /// UTC timestamp of the source snapshot (`YYYY-MM-DDTHH:MM:SSZ`).
    pub source_time_utc: String,
    /// Age of the snapshot in seconds (`>= 0`).
    pub staleness_seconds: u64,
    /// Number of unique valid deals requested in this bounded batch (`1..=50`).
    pub requested_count: u64,
    /// Number of accessible deal snapshots returned on this page.
    pub returned_count: u64,
    /// True iff all requested deals are accessible without hidden directions, truncation, or discrepancies.
    pub complete: bool,
    /// Per-currency batch aggregate totals (strictly `None` whenever `complete == false`).
    pub totals_by_currency: Option<Vec<CurrencyTotalV2>>,
    /// Accessible deal snapshots in canonical `dealUuid` order.
    pub snapshots: Vec<SettlementSnapshotV2>,
    /// Opaque scope- and snapshot-bound continuation token.
    pub next_cursor: Option<String>,
}

/// One confirmed movement row in `settlement.history.v2`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementMovementV2 {
    /// Unique leg identifier (`slg_...`) or batch identifier (`sbt_...`).
    pub movement_id: PrefixedUlid,
    /// Settlement batch identifier (`sbt_...`).
    pub batch_id: PrefixedUlid,
    /// Movement UTC date (`YYYY-MM-DD`).
    pub date: String,
    /// Effect on `paid`: `"+"` increases paid, `"-"` decreases paid (`UNALLOCATION`).
    pub sign: String,
    /// Positive minor amount with ISO 4217 currency.
    pub amount: WireMoney,
    /// Batch kind.
    pub kind: MovementKindV2,
    /// Non-empty basis reference (e.g. journal entry ID `je_...`).
    pub basis_ref: String,
    /// Original batch ID for `UNALLOCATION` (required non-null when `kind == Unallocation`).
    pub reversal_of_batch_id: Option<PrefixedUlid>,
}

/// Authoritative v2 movement history response for a single deal-linked invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementHistoryV2 {
    /// Always `"settlement.history.v2"`.
    pub kind: String,
    /// Always `"2.0"`.
    pub schema_version: String,
    /// Always `"v2"`.
    pub contract_version: String,
    /// Bound local organization ID.
    pub org_id: OrgId,
    /// Active role ID.
    pub role: String,
    /// Live local policy epoch (`>= 1`).
    pub policy_epoch: u64,
    /// Confirmed company mapping version (`>= 1`).
    pub mapping_version: u64,
    /// Confirmed placement assignment epoch (`>= 1`).
    pub assignment_epoch: u64,
    /// External deal UUIDv7.
    pub deal_uuid: Uuid,
    /// Local document identifier (`doc_...`).
    pub invoice_id: DocumentId,
    /// Verified ISO 4217 currency.
    pub currency: CurrencyCode,
    /// Deterministic snapshot token.
    pub snapshot: String,
    /// Monotonic settlement version (`^r[0-9]+$`).
    pub settlement_version: String,
    /// UTC timestamp of the source snapshot.
    pub source_time_utc: String,
    /// Age of the snapshot in seconds.
    pub staleness_seconds: u64,
    /// True iff all confirmed movements were returned with intact reversal links and matching balance.
    pub complete: bool,
    /// Confirmed net paid amount.
    pub net_paid: WireMoney,
    /// Remaining due amount (`totalGross - netPaid`).
    pub due: WireMoney,
    /// Ordered movement rows (each leg disclosed at most once).
    pub movements: Vec<SettlementMovementV2>,
    /// Opaque scope- and snapshot-bound continuation token.
    pub next_cursor: Option<String>,
}

/// Scope that a v2 pagination cursor is cryptographically bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorScopeV2<'a> {
    /// Active organization ID.
    pub org_id: &'a str,
    /// External deal UUIDv7.
    pub deal_uuid: &'a str,
    /// Optional invoice ID (set for movement history cursors).
    pub invoice_id: Option<&'a str>,
    /// Optional currency filter/binding.
    pub currency: Option<&'a str>,
    /// Active local role/persona.
    pub role: &'a str,
    /// Visible direction scope string.
    pub direction_scope: &'a str,
    /// External system namespace.
    pub external_system: &'a str,
    /// Active local policy epoch.
    pub policy_epoch: u64,
    /// Confirmed company mapping version.
    pub mapping_version: u64,
    /// Confirmed placement assignment epoch.
    pub assignment_epoch: u64,
    /// Settlement version (`r<N>`).
    pub settlement_version: &'a str,
    /// Snapshot digest.
    pub snapshot: &'a str,
    /// Page size limit (`1..=50`).
    pub limit: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpaqueCursorV2 {
    v: u8,
    last_key: String,
    scope: String,
    snapshot: String,
    settlement_version: String,
    currency: Option<String>,
    limit: u32,
    tag: String,
}

fn scope_digest_v2(s: &CursorScopeV2<'_>) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:settlement:cursor_scope:v2:");
    for part in [
        s.org_id,
        s.deal_uuid,
        s.invoice_id.unwrap_or(""),
        s.role,
        s.direction_scope,
        s.external_system,
    ] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.update(s.policy_epoch.to_be_bytes());
    h.update(s.mapping_version.to_be_bytes());
    h.update(s.assignment_epoch.to_be_bytes());
    h.update(s.limit.to_be_bytes());
    format!("{:x}", h.finalize())[..24].to_owned()
}

fn cursor_tag_v2(
    last_key: &str,
    scope: &str,
    snapshot: &str,
    settlement_version: &str,
    currency: Option<&str>,
    limit: u32,
) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:settlement:cursor:v2:");
    for part in [
        last_key,
        scope,
        snapshot,
        settlement_version,
        currency.unwrap_or(""),
    ] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.update(limit.to_be_bytes());
    format!("{:x}", h.finalize())[..24].to_owned()
}

/// Encodes an opaque v2 pagination cursor bound to scope, version, currency, snapshot, and limit.
#[must_use]
pub fn encode_cursor_v2(scope: &CursorScopeV2<'_>, last_key: &str) -> String {
    let scope_hash = scope_digest_v2(scope);
    let tag = cursor_tag_v2(
        last_key,
        &scope_hash,
        scope.snapshot,
        scope.settlement_version,
        scope.currency,
        scope.limit,
    );
    let payload = OpaqueCursorV2 {
        v: 2,
        last_key: last_key.to_owned(),
        scope: scope_hash,
        snapshot: scope.snapshot.to_owned(),
        settlement_version: scope.settlement_version.to_owned(),
        currency: scope.currency.map(str::to_owned),
        limit: scope.limit,
        tag,
    };
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes and validates a v2 cursor, rejecting malformed tokens (`422`), currency mismatch (`409`),
/// repeated cursors (`409`), and stale scope/snapshot/version (`409`).
pub fn decode_cursor_v2(
    token: &str,
    previous_cursor: Option<&str>,
    expected: &CursorScopeV2<'_>,
) -> Result<String, ProblemDetails> {
    if previous_cursor.is_some_and(|prev| !prev.is_empty() && prev == token) {
        return Err(repeated_cursor(
            "Repeated cursor detected; reload snapshot from page 1.",
        ));
    }
    if token.is_empty() || token.len() > 768 {
        return Err(invalid("invalid v2 cursor"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| invalid("invalid v2 cursor"))?;
    let payload: OpaqueCursorV2 =
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid v2 cursor"))?;
    if payload.v != 2
        || payload.last_key.is_empty()
        || !(1..=MAX_SNAPSHOT_V2_PAGE_LIMIT).contains(&payload.limit)
    {
        return Err(invalid("invalid v2 cursor"));
    }
    let expected_tag = cursor_tag_v2(
        &payload.last_key,
        &payload.scope,
        &payload.snapshot,
        &payload.settlement_version,
        payload.currency.as_deref(),
        payload.limit,
    );
    if payload.tag != expected_tag {
        return Err(invalid("invalid v2 cursor"));
    }
    if payload.currency.as_deref() != expected.currency {
        return Err(currency_mismatch(
            "Cursor currency does not match requested currency; reload snapshot from page 1.",
        ));
    }
    if payload.scope != scope_digest_v2(expected)
        || payload.snapshot != expected.snapshot
        || payload.settlement_version != expected.settlement_version
        || payload.limit != expected.limit
    {
        return Err(snapshot_stale(
            "Cursor scope, version, or snapshot changed; reload snapshot from page 1.",
        ));
    }
    Ok(payload.last_key)
}

/// Returns `409 aifina.conflict.currency_mismatch`.
pub fn currency_mismatch(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(CONFLICT_CURRENCY_MISMATCH_CODE, detail.to_string())
        .with_status(409)
        .with_hint("Reload the deal settlement snapshot from page 1 with a consistent currency.")
}

/// Returns `409 aifina.conflict.repeated_cursor`.
pub fn repeated_cursor(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(CONFLICT_REPEATED_CURSOR_CODE, detail.to_string())
        .with_status(409)
        .with_hint("Repeated pagination cursor rejected; reload snapshot from page 1.")
}

/// Derives `settlementState`, `due_minor`, and optional `discrepancyCode` without silently
/// coercing missing open items, negative paid, overpayment, or overflow.
#[must_use]
pub fn derive_settlement_state(
    open_item_present: bool,
    currency_mismatch_found: bool,
    broken_movement: Option<&'static str>,
    total_gross_minor: i64,
    paid_minor: i64,
) -> (SettlementStateV2, Option<i64>, Option<&'static str>) {
    if currency_mismatch_found {
        return (
            SettlementStateV2::ReconciliationRequired,
            total_gross_minor.checked_sub(paid_minor),
            Some("currency_mismatch"),
        );
    }
    if let Some(code) = broken_movement {
        return (
            SettlementStateV2::ReconciliationRequired,
            total_gross_minor.checked_sub(paid_minor),
            Some(code),
        );
    }
    if !open_item_present {
        return (
            SettlementStateV2::NoOpenItem,
            Some(total_gross_minor),
            Some("open_item_missing"),
        );
    }
    if paid_minor < 0 {
        return (
            SettlementStateV2::ReconciliationRequired,
            total_gross_minor.checked_sub(paid_minor),
            Some("negative_net_paid"),
        );
    }
    let Some(due_minor) = total_gross_minor.checked_sub(paid_minor) else {
        return (
            SettlementStateV2::ReconciliationRequired,
            None,
            Some("arithmetic_overflow"),
        );
    };
    if paid_minor > total_gross_minor {
        return (
            SettlementStateV2::ReconciliationRequired,
            Some(due_minor),
            Some("overpayment"),
        );
    }
    if paid_minor == 0 {
        (SettlementStateV2::Unpaid, Some(due_minor), None)
    } else if paid_minor == total_gross_minor {
        (SettlementStateV2::Paid, Some(0), None)
    } else {
        (SettlementStateV2::Partial, Some(due_minor), None)
    }
}

/// Computes per-currency totals for `POSTED` invoices using checked `i64` arithmetic.
///
/// Excludes `DRAFT` / `CANCELLED` rows without active open items or movements, and returns
/// `None` if any row requires reconciliation, any `POSTED` row lacks an open item
/// (`NO_OPEN_ITEM`), any non-`POSTED` row carries an active open item or movement, or addition
/// overflows (preventing misleading totals).
#[must_use]
pub fn compute_totals_by_currency(rows: &[InvoiceRowV2]) -> Option<Vec<CurrencyTotalV2>> {
    let mut acc: BTreeMap<CurrencyCode, (i64, i64, i64, u64)> = BTreeMap::new();
    for row in rows {
        if row.total_gross.currency != row.currency
            || row.paid.currency != row.currency
            || row.due.currency != row.currency
            || row.settlement_state == SettlementStateV2::ReconciliationRequired
        {
            return None;
        }
        if row.document_status != DocumentStatusV2::Posted {
            if row.open_item_present || row.history_available {
                return None;
            }
            continue;
        }
        if row.settlement_state == SettlementStateV2::NoOpenItem || !row.open_item_present {
            return None;
        }
        let entry = acc.entry(row.currency).or_insert((0, 0, 0, 0));
        entry.0 = entry.0.checked_add(row.total_gross.minor)?;
        entry.1 = entry.1.checked_add(row.paid.minor)?;
        entry.2 = entry.2.checked_add(row.due.minor)?;
        entry.3 = entry.3.checked_add(1)?;
    }
    Some(
        acc.into_iter()
            .map(|(currency, (gross, paid, due, count))| CurrencyTotalV2 {
                currency,
                total_gross: WireMoney::new(gross, currency),
                paid: WireMoney::new(paid, currency),
                due: WireMoney::new(due, currency),
                invoice_count: count,
            })
            .collect(),
    )
}

/// Formats Unix epoch milliseconds as RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
#[must_use]
pub fn format_utc_rfc3339(epoch_ms: i64) -> String {
    let ts = Timestamp::from_millisecond(epoch_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    ts.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Formats Unix epoch milliseconds as ISO UTC calendar date (`YYYY-MM-DD`).
#[must_use]
pub fn format_utc_date(epoch_ms: i64) -> String {
    let ts = Timestamp::from_millisecond(epoch_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    ts.strftime("%Y-%m-%d").to_string()
}

/// Builds a canonical composite row key: `<orgId>:<dealUuid>:<invoiceId>:<currency>`.
#[must_use]
pub fn row_key_v2(
    org_id: &OrgId,
    deal_uuid: &Uuid,
    invoice_id: &DocumentId,
    currency: CurrencyCode,
) -> String {
    format!("{org_id}:{deal_uuid}:{invoice_id}:{currency}")
}
