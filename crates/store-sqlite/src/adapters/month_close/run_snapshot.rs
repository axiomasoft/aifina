//! Immutable SQLite 3.54+ STRICT close-run snapshot reader (`J07b`).
//!
//! Reads a single run strictly scoped by `(org_id, book_code, posting_period, id)` (or original
//! `intent_key` for reconciliation within current rights), enforcing per-detail access controls.
//! Never substitutes the currently active `SUCCEEDED` run or live ledger balances when a snapshot
//! is missing or carries `LEGACY_V1_UNKNOWN` origin. All monetary fields emit `WireMoney`.

use aifina_core::{CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::CloseRunStatus;
use aifina_ledger::domain::month_close::consent::{
    CloseReceiptV2, LEGACY_CLOSE_SCHEMA_V1, LEGACY_ORIGIN_UNKNOWN,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::{Value, json};

use super::db_err;
use super::policy_loader::load_org_currency;

const CONFIRMED_ORIGIN_V2: &str = "CONFIRMED_V2";
const RESTRICTED_SCOPE_WARNING: &str = "RESTRICTED_DETAIL_SCOPE";

/// Selector binding a close-run snapshot read to `(org_id from ctx, book, period, id)`.
#[derive(Debug, Clone)]
pub struct RunSnapshotFilter<'a> {
    /// Accounting book scope (`RSBU` / `MGMT` / `MGMT_ELIM`).
    pub book_code: BookScope,
    /// Posting period (`YYYY-MM`).
    pub posting_period: &'a str,
    /// Exact close run identifier (`mcr_...`).
    pub close_run_id: &'a PrefixedUlid,
}

/// Per-section access decisions enforced for a caller reading close-run details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDetailAccess {
    /// Caller may view confirmed provenance (`authorId`, `intentKey`, epochs, policy, budget).
    pub can_read_provenance: bool,
    /// Caller may view the frozen trial-balance snapshot (`osvSnapshot`).
    pub can_read_osv: bool,
    /// Caller may view per-source readiness snapshots (`sourceSnapshots`).
    pub can_read_sources: bool,
    /// Caller may view late-document posting links frozen into this run.
    pub can_read_late_links: bool,
    /// Caller may view VAT 170 / PBU 18 detail counts and drill-down queries.
    pub can_read_tax_details: bool,
}

impl RunDetailAccess {
    #[must_use]
    pub(crate) fn for_ctx(ctx: &TenantCtx) -> Self {
        let full = can_read_full_close_detail(ctx);
        Self {
            can_read_provenance: full,
            can_read_osv: full,
            can_read_sources: full,
            can_read_late_links: full,
            can_read_tax_details: full,
        }
    }
}

/// Frozen per-source readiness snapshot read from `fin_month_close_source_snap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSourceSnapshotView {
    /// Snapshot row identifier (`mcs_...`).
    pub id: String,
    /// Source category (`LEDGER_PRECHECK`, `EXPECTED_SHIFT`, `BUDGET_SLICE`, ...).
    pub source_kind: String,
    /// Captured source/pack/budget version.
    pub source_version: Option<String>,
    /// Parsed read boundary snapshot, when captured.
    pub read_boundary: Option<Value>,
    /// Confirmed item count when `is_complete` is true.
    pub verified_count: Option<i64>,
    /// Whether the source read completed without truncation or unavailability.
    pub is_complete: bool,
    /// Blocking finding count observed under lock.
    pub blocking_count: i64,
    /// Warning finding count observed under lock.
    pub warning_count: i64,
    /// Canonical `sha256:...` digest of the source snapshot.
    pub source_digest: Option<String>,
    /// Optional external case/reconciliation reference.
    pub evidence_ref: Option<String>,
    /// Recording timestamp (UTC epoch ms).
    pub recorded_at_ms: i64,
}

/// Immutable detail view of a single close run (active, `SUPERSEDED`, or `LEGACY_V1_UNKNOWN`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSnapshotDetail {
    /// Run identifier (`mcr_...`).
    pub id: String,
    /// Accounting book (`RSBU` / `MGMT` / `MGMT_ELIM`).
    pub book_code: String,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// December year-reformation marker.
    pub is_year_reformation: bool,
    /// License admission epoch recorded on the run row.
    pub license_admission_epoch: i64,
    /// 64-hex financial fingerprint.
    pub financial_fingerprint: String,
    /// Predecessor close run ID, when this run superseded an earlier one.
    pub superseded_run_id: Option<String>,
    /// Lifecycle status (`RUNNING`, `SUCCEEDED`, `SUPERSEDED`, `FAILED_ROLLED_BACK`).
    pub status: String,
    /// Run start timestamp (UTC epoch ms).
    pub started_at: i64,
    /// Run completion timestamp (UTC epoch ms), if finalized.
    pub completed_at: Option<i64>,
    /// PBU 18 rounded term count from the run row.
    pub pbu18_rounded_terms_count: i64,
    /// PBU 18 identity residual emitted strictly as `WireMoney`.
    pub pbu18_identity_residual: WireMoney,
    /// Origin status (`CONFIRMED_V2` or `LEGACY_V1_UNKNOWN`).
    pub origin_status: String,
    /// Provenance schema version (`1` for legacy unknown, `2` for confirmed v2).
    pub schema_version: i64,
    /// True iff provenance was cryptographically confirmed (`CONFIRMED_V2`).
    pub origin_confirmed: bool,
    /// True when the run lacks verified origin and must be refreshed before new actions.
    pub refresh_required: bool,
    /// True iff the frozen `osv_snapshot_jcs` is persisted and confirmed.
    pub snapshot_available: bool,
    /// True iff the caller may open the immutable detail view without fabricated fallback.
    pub detail_allowed: bool,
    /// Explicit warning codes (`LEGACY_ORIGIN_UNKNOWN`, `RESTRICTED_DETAIL_SCOPE`).
    pub warnings: Vec<String>,
    /// Per-detail access decisions evaluated for the caller.
    pub detail_access: RunDetailAccess,
    /// Attempt receipt identifier (`mch_...`), if confirmed and permitted.
    pub attempt_receipt_id: Option<String>,
    /// Original idempotency/intent key, if confirmed and permitted.
    pub intent_key: Option<String>,
    /// `sha256:...` body digest, if confirmed and permitted.
    pub body_digest: Option<String>,
    /// `sha256:...` composite input digest, if confirmed and permitted.
    pub composite_input_digest: Option<String>,
    /// Confirming author actor ID, if confirmed and permitted.
    pub author_id: Option<String>,
    /// Authorization permission epoch at close time, if confirmed and permitted.
    pub permission_epoch: Option<i64>,
    /// Policy/context version (`p7`, `p8`, ...), if confirmed and permitted.
    pub policy_version: Option<String>,
    /// Period lock epoch at close time, if confirmed and permitted.
    pub period_lock_epoch: Option<i64>,
    /// Budget revision label (`v1`, `v2`, ...), if confirmed and permitted.
    pub budget_version: Option<String>,
    /// Planned budget ceiling (`WireMoney`), if confirmed and permitted.
    pub budget_plan: Option<WireMoney>,
    /// Confirmed actual budget spend (`WireMoney`), if confirmed and permitted.
    pub budget_actual: Option<WireMoney>,
    /// Variance `actual - plan` (`WireMoney`), if confirmed and permitted.
    pub budget_variance: Option<WireMoney>,
    /// Verified readiness snapshot digest, if confirmed and permitted.
    pub readiness_snapshot_digest: Option<String>,
    /// Outcome classification (`EXECUTED_FRESH`, `SUPERSEDED_AND_REEXECUTED`, `NOOP_IDEMPOTENT`).
    pub outcome_kind: Option<String>,
    /// Receipt recording timestamp (UTC epoch ms), if confirmed and permitted.
    pub recorded_at_ms: Option<i64>,
    /// Frozen warning acknowledgements JSON, if confirmed and permitted.
    pub warning_acks: Option<Value>,
    /// Frozen source/policy/budget/late-link versions JSON, if confirmed and permitted.
    pub source_versions: Option<Value>,
    /// Frozen late-document posting links recorded at run execution time.
    pub late_posting_links: Vec<Value>,
    /// Frozen emitted close journal entry IDs, if confirmed and permitted.
    pub emitted_entry_ids: Option<Vec<String>>,
    /// Frozen reversal journal entry IDs posted for the superseded predecessor.
    pub reversed_entry_ids: Option<Vec<String>>,
    /// Frozen trial-balance snapshot captured at commit (never substituted from live GL).
    pub osv_snapshot: Option<Value>,
    /// Per-source readiness snapshots stored for this run.
    pub source_snapshots: Vec<RunSourceSnapshotView>,
    /// Count of `tax_vat_170_proportion_snap` rows linked to this run, when permitted.
    pub vat170_count: Option<i64>,
    /// Count of `tax_deferred_balance_snap` rows linked to this run, when permitted.
    pub deferred_balance_count: Option<i64>,
    /// Count of `tax_deferred_item_snap` rows linked to this run, when permitted.
    pub deferred_item_count: Option<i64>,
    /// Parsed `CloseReceiptV2` with `status` synced to the live run lifecycle status.
    pub receipt_v2: Option<CloseReceiptV2>,
}

/// Checks whether the caller holds full non-restricted scope for close-run detail views.
#[must_use]
pub(crate) fn can_read_full_close_detail(ctx: &TenantCtx) -> bool {
    ctx.read_sensitive && ctx.visible_direction_ids == "*"
}

pub(crate) fn close_detail_forbidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.close_detail_forbidden",
        "full sensitive organization scope is required to read month-close run details",
    )
    .with_status(403)
}

fn close_run_not_found(scope: &str) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.ledger.close_run_not_found",
        format!("month-close run not found for {scope}"),
    )
    .with_status(404)
}

fn close_run_snapshot_missing(close_run_id: &str) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.ledger.close_run_snapshot_missing",
        format!(
            "immutable snapshot unavailable for close run `{close_run_id}` (origin LEGACY_V1_UNKNOWN); current run and live balances are never substituted"
        ),
    )
    .with_status(409)
}

/// Checks whether forward migration `0019` history tables exist in SQLite.
pub(crate) fn has_history_tables(conn: &Connection) -> Result<bool, ProblemDetails> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='fin_month_close_attempt_receipt') \
         AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='fin_month_close_source_snap')",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|v| v != 0)
    .map_err(db_err)
}

fn parse_opt_json(raw: Option<String>) -> Result<Option<Value>, ProblemDetails> {
    raw.map(|s| serde_json::from_str::<Value>(&s))
        .transpose()
        .map_err(db_err)
}

fn parse_opt_string_vec(raw: Option<String>) -> Result<Option<Vec<String>>, ProblemDetails> {
    raw.map(|s| serde_json::from_str::<Vec<String>>(&s))
        .transpose()
        .map_err(db_err)
}

fn parse_currency(
    raw: Option<&str>,
    fallback: CurrencyCode,
) -> Result<CurrencyCode, ProblemDetails> {
    match raw {
        Some(code) => CurrencyCode::parse(code).map_err(db_err),
        None => Ok(fallback),
    }
}

fn parse_run_status(status: &str) -> Result<CloseRunStatus, ProblemDetails> {
    match status {
        "RUNNING" => Ok(CloseRunStatus::Running),
        "SUCCEEDED" => Ok(CloseRunStatus::Succeeded),
        "SUPERSEDED" => Ok(CloseRunStatus::Superseded),
        "FAILED_ROLLED_BACK" => Ok(CloseRunStatus::FailedRolledBack),
        other => Err(db_err(format!("unknown close run status: {other}"))),
    }
}

fn load_source_snapshots(
    conn: &Connection,
    org: &str,
    close_run_id: &str,
) -> Result<Vec<RunSourceSnapshotView>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT id, source_kind, source_version, read_boundary_jcs, verified_count, \
                    is_complete, blocking_count, warning_count, source_digest, evidence_ref, \
                    recorded_at_ms \
             FROM fin_month_close_source_snap \
             WHERE org_id = ?1 AND close_run_id = ?2 \
             ORDER BY source_kind ASC, id ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![org, close_run_id], |r| {
            let boundary_raw: Option<String> = r.get("read_boundary_jcs")?;
            Ok((
                r.get::<_, String>("id")?,
                r.get::<_, String>("source_kind")?,
                r.get::<_, Option<String>>("source_version")?,
                boundary_raw,
                r.get::<_, Option<i64>>("verified_count")?,
                r.get::<_, i64>("is_complete")? != 0,
                r.get::<_, i64>("blocking_count")?,
                r.get::<_, i64>("warning_count")?,
                r.get::<_, Option<String>>("source_digest")?,
                r.get::<_, Option<String>>("evidence_ref")?,
                r.get::<_, i64>("recorded_at_ms")?,
            ))
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    rows.into_iter()
        .map(|t| {
            Ok(RunSourceSnapshotView {
                id: t.0,
                source_kind: t.1,
                source_version: t.2,
                read_boundary: parse_opt_json(t.3)?,
                verified_count: t.4,
                is_complete: t.5,
                blocking_count: t.6,
                warning_count: t.7,
                source_digest: t.8,
                evidence_ref: t.9,
                recorded_at_ms: t.10,
            })
        })
        .collect()
}

fn count_tax_rows(
    conn: &Connection,
    org: &str,
    close_run_id: &str,
) -> Result<(i64, i64, i64), ProblemDetails> {
    conn.query_row(
        "SELECT \
            (SELECT COUNT(*) FROM tax_vat_170_proportion_snap \
              WHERE org_id = ?1 AND close_run_id = ?2) AS vat_cnt, \
            (SELECT COUNT(*) FROM tax_deferred_balance_snap \
              WHERE org_id = ?1 AND close_run_id = ?2) AS bal_cnt, \
            (SELECT COUNT(*) FROM tax_deferred_item_snap \
              WHERE org_id = ?1 AND close_run_id = ?2) AS item_cnt",
        params![org, close_run_id],
        |r| Ok((r.get("vat_cnt")?, r.get("bal_cnt")?, r.get("item_cnt")?)),
    )
    .map_err(db_err)
}

const RUN_HEADER_COLUMNS: &str = "\
r.id, r.book_code, r.posting_period, r.is_year_reformation, r.license_admission_epoch, \
r.input_fingerprint, r.superseded_run_id, r.pbu18_rounded_terms_count, \
r.pbu18_identity_residual_minor, r.status, r.started_at, r.completed_at";

const RUN_WITH_RECEIPT_COLUMNS: &str = "\
r.id, r.book_code, r.posting_period, r.is_year_reformation, r.license_admission_epoch, \
r.input_fingerprint, r.superseded_run_id, r.pbu18_rounded_terms_count, \
r.pbu18_identity_residual_minor, r.status, r.started_at, r.completed_at, \
a.id AS attempt_receipt_id, \
COALESCE(a.origin_status, 'LEGACY_V1_UNKNOWN') AS origin_status, \
COALESCE(a.schema_version, 1) AS schema_version, \
a.intent_key, a.body_digest, a.composite_input_digest, a.actor_id, \
a.permission_epoch, a.policy_version, a.period_lock_epoch, \
a.budget_version, a.currency_code, a.budget_plan_minor, a.budget_actual_minor, \
a.budget_variance_minor, a.readiness_snapshot_digest, a.warning_acks_jcs, \
a.source_versions_jcs, a.emitted_entry_ids_jcs, a.reversed_entry_ids_jcs, \
a.osv_snapshot_jcs, a.outcome_kind, a.receipt_jcs, a.recorded_at_ms";

fn map_detail_row(
    row: &Row<'_>,
    has_history: bool,
    org_cur: CurrencyCode,
) -> rusqlite::Result<RawRunRow> {
    let base = RawRunRow {
        id: row.get("id")?,
        book_code: row.get("book_code")?,
        posting_period: row.get("posting_period")?,
        is_year_reformation: row.get::<_, i64>("is_year_reformation")? != 0,
        license_admission_epoch: row.get("license_admission_epoch")?,
        financial_fingerprint: row.get("input_fingerprint")?,
        superseded_run_id: row.get("superseded_run_id")?,
        pbu18_rounded_terms_count: row.get("pbu18_rounded_terms_count")?,
        pbu18_identity_residual_minor: row.get("pbu18_identity_residual_minor")?,
        status: row.get("status")?,
        started_at: row.get("started_at")?,
        completed_at: row.get("completed_at")?,
        origin_status: if has_history {
            row.get("origin_status")?
        } else {
            "LEGACY_V1_UNKNOWN".to_owned()
        },
        schema_version: if has_history {
            row.get("schema_version")?
        } else {
            i64::from(LEGACY_CLOSE_SCHEMA_V1.parse::<u8>().unwrap_or(1))
        },
        osv_raw: if has_history {
            row.get("osv_snapshot_jcs")?
        } else {
            None
        },
        attempt_receipt_id: if has_history {
            row.get("attempt_receipt_id")?
        } else {
            None
        },
        intent_key: if has_history {
            row.get("intent_key")?
        } else {
            None
        },
        body_digest: if has_history {
            row.get("body_digest")?
        } else {
            None
        },
        composite_input_digest: if has_history {
            row.get("composite_input_digest")?
        } else {
            None
        },
        actor_id: if has_history {
            row.get("actor_id")?
        } else {
            None
        },
        permission_epoch: if has_history {
            row.get("permission_epoch")?
        } else {
            None
        },
        policy_version: if has_history {
            row.get("policy_version")?
        } else {
            None
        },
        period_lock_epoch: if has_history {
            row.get("period_lock_epoch")?
        } else {
            None
        },
        budget_version: if has_history {
            row.get("budget_version")?
        } else {
            None
        },
        currency_code: if has_history {
            row.get("currency_code")?
        } else {
            None
        },
        budget_plan_minor: if has_history {
            row.get("budget_plan_minor")?
        } else {
            None
        },
        budget_actual_minor: if has_history {
            row.get("budget_actual_minor")?
        } else {
            None
        },
        budget_variance_minor: if has_history {
            row.get("budget_variance_minor")?
        } else {
            None
        },
        readiness_snapshot_digest: if has_history {
            row.get("readiness_snapshot_digest")?
        } else {
            None
        },
        warning_acks_raw: if has_history {
            row.get("warning_acks_jcs")?
        } else {
            None
        },
        source_versions_raw: if has_history {
            row.get("source_versions_jcs")?
        } else {
            None
        },
        emitted_raw: if has_history {
            row.get("emitted_entry_ids_jcs")?
        } else {
            None
        },
        reversed_raw: if has_history {
            row.get("reversed_entry_ids_jcs")?
        } else {
            None
        },
        outcome_kind: if has_history {
            row.get("outcome_kind")?
        } else {
            None
        },
        receipt_raw: if has_history {
            row.get("receipt_jcs")?
        } else {
            None
        },
        recorded_at_ms: if has_history {
            row.get("recorded_at_ms")?
        } else {
            None
        },
        org_cur,
    };
    Ok(base)
}

struct RawRunRow {
    id: String,
    book_code: String,
    posting_period: String,
    is_year_reformation: bool,
    license_admission_epoch: i64,
    financial_fingerprint: String,
    superseded_run_id: Option<String>,
    pbu18_rounded_terms_count: i64,
    pbu18_identity_residual_minor: i64,
    status: String,
    started_at: i64,
    completed_at: Option<i64>,
    origin_status: String,
    schema_version: i64,
    osv_raw: Option<String>,
    attempt_receipt_id: Option<String>,
    intent_key: Option<String>,
    body_digest: Option<String>,
    composite_input_digest: Option<String>,
    actor_id: Option<String>,
    permission_epoch: Option<i64>,
    policy_version: Option<String>,
    period_lock_epoch: Option<i64>,
    budget_version: Option<String>,
    currency_code: Option<String>,
    budget_plan_minor: Option<i64>,
    budget_actual_minor: Option<i64>,
    budget_variance_minor: Option<i64>,
    readiness_snapshot_digest: Option<String>,
    warning_acks_raw: Option<String>,
    source_versions_raw: Option<String>,
    emitted_raw: Option<String>,
    reversed_raw: Option<String>,
    outcome_kind: Option<String>,
    receipt_raw: Option<String>,
    recorded_at_ms: Option<i64>,
    org_cur: CurrencyCode,
}

fn build_snapshot(
    conn: &Connection,
    ctx: &TenantCtx,
    raw: RawRunRow,
    has_history: bool,
) -> Result<RunSnapshotDetail, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let access = RunDetailAccess::for_ctx(ctx);
    let origin_confirmed = raw.origin_status == CONFIRMED_ORIGIN_V2;
    let snapshot_available = origin_confirmed && raw.osv_raw.is_some();
    let detail_allowed = snapshot_available && access.can_read_provenance;

    let mut warnings = Vec::new();
    if !origin_confirmed {
        warnings.push(LEGACY_ORIGIN_UNKNOWN.to_owned());
    }
    if !access.can_read_provenance {
        warnings.push(RESTRICTED_SCOPE_WARNING.to_owned());
    }

    let id = raw.id;
    let mut detail = RunSnapshotDetail {
        id: id.clone(),
        book_code: raw.book_code,
        posting_period: raw.posting_period,
        is_year_reformation: raw.is_year_reformation,
        license_admission_epoch: raw.license_admission_epoch,
        financial_fingerprint: raw.financial_fingerprint,
        superseded_run_id: raw.superseded_run_id,
        status: raw.status.clone(),
        started_at: raw.started_at,
        completed_at: raw.completed_at,
        pbu18_rounded_terms_count: raw.pbu18_rounded_terms_count,
        pbu18_identity_residual: WireMoney::new(raw.pbu18_identity_residual_minor, raw.org_cur),
        origin_status: raw.origin_status,
        schema_version: raw.schema_version,
        origin_confirmed,
        refresh_required: !origin_confirmed,
        snapshot_available,
        detail_allowed,
        warnings,
        detail_access: access.clone(),
        attempt_receipt_id: None,
        intent_key: None,
        body_digest: None,
        composite_input_digest: None,
        author_id: None,
        permission_epoch: None,
        policy_version: None,
        period_lock_epoch: None,
        budget_version: None,
        budget_plan: None,
        budget_actual: None,
        budget_variance: None,
        readiness_snapshot_digest: None,
        outcome_kind: None,
        recorded_at_ms: None,
        warning_acks: None,
        source_versions: None,
        late_posting_links: Vec::new(),
        emitted_entry_ids: None,
        reversed_entry_ids: None,
        osv_snapshot: None,
        source_snapshots: Vec::new(),
        vat170_count: None,
        deferred_balance_count: None,
        deferred_item_count: None,
        receipt_v2: None,
    };

    if has_history && origin_confirmed && access.can_read_provenance {
        let cur = parse_currency(raw.currency_code.as_deref(), raw.org_cur)?;
        let source_versions = parse_opt_json(raw.source_versions_raw)?;
        let late_posting_links = if access.can_read_late_links {
            source_versions
                .as_ref()
                .and_then(|v| v.get("latePostingLinks"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut receipt_v2 = raw
            .receipt_raw
            .map(|s| serde_json::from_str::<CloseReceiptV2>(&s))
            .transpose()
            .map_err(db_err)?;
        if let Some(ref mut rec) = receipt_v2 {
            rec.status = parse_run_status(&raw.status)?;
        }
        detail.attempt_receipt_id = raw.attempt_receipt_id;
        detail.intent_key = raw.intent_key;
        detail.body_digest = raw.body_digest;
        detail.composite_input_digest = raw.composite_input_digest;
        detail.author_id = raw.actor_id;
        detail.permission_epoch = raw.permission_epoch;
        detail.policy_version = raw.policy_version;
        detail.period_lock_epoch = raw.period_lock_epoch;
        detail.budget_version = raw.budget_version;
        detail.budget_plan = raw.budget_plan_minor.map(|m| WireMoney::new(m, cur));
        detail.budget_actual = raw.budget_actual_minor.map(|m| WireMoney::new(m, cur));
        detail.budget_variance = raw.budget_variance_minor.map(|m| WireMoney::new(m, cur));
        detail.readiness_snapshot_digest = raw.readiness_snapshot_digest;
        detail.outcome_kind = raw.outcome_kind;
        detail.recorded_at_ms = raw.recorded_at_ms;
        detail.warning_acks = parse_opt_json(raw.warning_acks_raw)?;
        detail.source_versions = source_versions;
        detail.late_posting_links = late_posting_links;
        detail.emitted_entry_ids = parse_opt_string_vec(raw.emitted_raw)?;
        detail.reversed_entry_ids = parse_opt_string_vec(raw.reversed_raw)?;
        detail.osv_snapshot = if access.can_read_osv {
            parse_opt_json(raw.osv_raw)?
        } else {
            None
        };
        detail.receipt_v2 = receipt_v2;
        if access.can_read_sources {
            detail.source_snapshots = load_source_snapshots(conn, org, &id)?;
        }
    }

    if access.can_read_tax_details {
        let (vat_cnt, bal_cnt, item_cnt) = count_tax_rows(conn, org, &id)?;
        detail.vat170_count = Some(vat_cnt);
        detail.deferred_balance_count = Some(bal_cnt);
        detail.deferred_item_count = Some(item_cnt);
    }

    Ok(detail)
}

/// Loads an immutable close-run snapshot strictly by `(ctx.org_id, book_code, posting_period, id)`.
///
/// Returns `404 aifina.ledger.close_run_not_found` when absent or outside the org/book/period
/// scope — never substitutes the active `SUCCEEDED` run.
pub fn load_run_snapshot_by_id(
    conn: &Connection,
    ctx: &TenantCtx,
    filter: RunSnapshotFilter<'_>,
) -> Result<RunSnapshotDetail, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let org_cur = load_org_currency(conn, org)?;
    let has_history = has_history_tables(conn)?;
    let sql = if has_history {
        format!(
            "SELECT {RUN_WITH_RECEIPT_COLUMNS} \
             FROM fin_month_close_run r \
             LEFT JOIN fin_month_close_attempt_receipt a \
               ON a.org_id = r.org_id AND a.close_run_id = r.id \
             WHERE r.org_id = ?1 AND r.book_code = ?2 AND r.posting_period = ?3 AND r.id = ?4"
        )
    } else {
        format!(
            "SELECT {RUN_HEADER_COLUMNS} \
             FROM fin_month_close_run r \
             WHERE r.org_id = ?1 AND r.book_code = ?2 AND r.posting_period = ?3 AND r.id = ?4"
        )
    };
    let raw = conn
        .query_row(
            &sql,
            params![
                org,
                filter.book_code.as_str(),
                filter.posting_period,
                filter.close_run_id.as_str()
            ],
            |r| map_detail_row(r, has_history, org_cur),
        )
        .optional()
        .map_err(db_err)?;
    let Some(raw) = raw else {
        return Err(close_run_not_found(&format!(
            "{}/{}/{}",
            filter.book_code.as_str(),
            filter.posting_period,
            filter.close_run_id.as_str()
        )));
    };
    build_snapshot(conn, ctx, raw, has_history)
}

/// Loads an immutable close-run snapshot by original `intent_key` strictly within the caller's
/// current rights and `(org_id, book_code, posting_period)`.
///
/// Enforces `403` for restricted callers so probing confidential intent keys is impossible.
pub fn load_run_snapshot_by_intent_key(
    conn: &Connection,
    ctx: &TenantCtx,
    book_code: BookScope,
    posting_period: &str,
    intent_key: &str,
) -> Result<RunSnapshotDetail, ProblemDetails> {
    if !can_read_full_close_detail(ctx) {
        return Err(close_detail_forbidden());
    }
    if !has_history_tables(conn)? {
        return Err(close_run_not_found(&format!(
            "{}/{posting_period}/intent",
            book_code.as_str()
        )));
    }
    let org = ctx.org_id.as_str();
    let org_cur = load_org_currency(conn, org)?;
    let sql = format!(
        "SELECT {RUN_WITH_RECEIPT_COLUMNS} \
         FROM fin_month_close_attempt_receipt a \
         JOIN fin_month_close_run r \
           ON r.org_id = a.org_id AND r.id = a.close_run_id \
         WHERE a.org_id = ?1 AND r.book_code = ?2 AND r.posting_period = ?3 AND a.intent_key = ?4"
    );
    let raw = conn
        .query_row(
            &sql,
            params![org, book_code.as_str(), posting_period, intent_key],
            |r| map_detail_row(r, true, org_cur),
        )
        .optional()
        .map_err(db_err)?;
    let Some(raw) = raw else {
        return Err(close_run_not_found(&format!(
            "{}/{posting_period}/intent",
            book_code.as_str()
        )));
    };
    build_snapshot(conn, ctx, raw, true)
}

/// Loads a confirmed immutable snapshot by ID and fails closed (`403` / `409`) if the caller
/// lacks detail scope or if the run lacks a persisted `CONFIRMED_V2` snapshot.
pub fn require_confirmed_run_snapshot_by_id(
    conn: &Connection,
    ctx: &TenantCtx,
    filter: RunSnapshotFilter<'_>,
) -> Result<RunSnapshotDetail, ProblemDetails> {
    if !can_read_full_close_detail(ctx) {
        return Err(close_detail_forbidden());
    }
    let detail = load_run_snapshot_by_id(conn, ctx, filter)?;
    if !detail.snapshot_available {
        return Err(close_run_snapshot_missing(&detail.id));
    }
    Ok(detail)
}

/// Extended close-run query scoped by `(org_id, book_code, posting_period, optional id)`.
/// Returns JSON with `originMetadataAvailable` and per-run provenance + `detailAccess`.
pub fn query_runs_by_scope(
    conn: &Connection,
    ctx: &TenantCtx,
    book_code: BookScope,
    posting_period: &str,
    close_run_id: Option<&PrefixedUlid>,
) -> Result<Value, ProblemDetails> {
    if let Some(run_id) = close_run_id {
        let detail = load_run_snapshot_by_id(
            conn,
            ctx,
            RunSnapshotFilter {
                book_code,
                posting_period,
                close_run_id: run_id,
            },
        )?;
        let has_history = has_history_tables(conn)?;
        return Ok(json!({
            "originMetadataAvailable": has_history,
            "runs": [detail],
        }));
    }
    let org = ctx.org_id.as_str();
    let org_cur = load_org_currency(conn, org)?;
    let has_history = has_history_tables(conn)?;
    let sql = if has_history {
        format!(
            "SELECT {RUN_WITH_RECEIPT_COLUMNS} \
             FROM fin_month_close_run r \
             LEFT JOIN fin_month_close_attempt_receipt a \
               ON a.org_id = r.org_id AND a.close_run_id = r.id \
             WHERE r.org_id = ?1 AND r.book_code = ?2 AND r.posting_period = ?3 \
             ORDER BY r.started_at ASC, r.id ASC"
        )
    } else {
        format!(
            "SELECT {RUN_HEADER_COLUMNS} \
             FROM fin_month_close_run r \
             WHERE r.org_id = ?1 AND r.book_code = ?2 AND r.posting_period = ?3 \
             ORDER BY r.started_at ASC, r.id ASC"
        )
    };
    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let rows = stmt
        .query_map(params![org, book_code.as_str(), posting_period], |r| {
            map_detail_row(r, has_history, org_cur)
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    let mut items = Vec::with_capacity(rows.len());
    for raw in rows {
        items.push(build_snapshot(conn, ctx, raw, has_history)?);
    }
    Ok(json!({
        "originMetadataAvailable": has_history,
        "runs": items,
    }))
}
