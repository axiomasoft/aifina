//! Immutable PostgreSQL 19 close-run snapshot reader (`J07a`).
//!
//! Reads a single run strictly scoped by `(org_id, book_code, posting_period, id)` (or original
//! `intent_key` for reconciliation within current rights), enforcing per-detail access controls.
//! Never substitutes the currently active `SUCCEEDED` run or live ledger balances when a snapshot
//! is missing or carries `LEGACY_V1_UNKNOWN` origin. All monetary fields emit `WireMoney`.

use aifina_core::{CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::consent::{
    CloseReceiptV2, LEGACY_CLOSE_SCHEMA_V1, LEGACY_ORIGIN_UNKNOWN,
};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};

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
    /// Caller may view confirmed provenance (`actorId`, `intentKey`, epochs, policy, budget).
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

/// Frozen per-source readiness snapshot read from `public.fin_month_close_source_snap`.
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

/// Checks whether forward migration `0019` history tables exist in `public`.
pub(crate) async fn has_history_tables(conn: &mut PgConnection) -> Result<bool, ProblemDetails> {
    sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('public.fin_month_close_attempt_receipt') IS NOT NULL \
         AND to_regclass('public.fin_month_close_source_snap') IS NOT NULL",
    )
    .fetch_one(&mut *conn)
    .await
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

async fn load_source_snapshots(
    conn: &mut PgConnection,
    org: &str,
    close_run_id: &str,
) -> Result<Vec<RunSourceSnapshotView>, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT id, source_kind, source_version, read_boundary_jcs, verified_count, \
                is_complete, blocking_count, warning_count, source_digest, evidence_ref, \
                recorded_at_ms \
         FROM public.fin_month_close_source_snap \
         WHERE org_id = $1 AND close_run_id = $2 \
         ORDER BY source_kind ASC, id ASC",
    )
    .bind(org)
    .bind(close_run_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    rows.iter()
        .map(|r| {
            let boundary_raw: Option<String> = r.try_get("read_boundary_jcs").map_err(db_err)?;
            Ok(RunSourceSnapshotView {
                id: r.try_get("id").map_err(db_err)?,
                source_kind: r.try_get("source_kind").map_err(db_err)?,
                source_version: r.try_get("source_version").map_err(db_err)?,
                read_boundary: parse_opt_json(boundary_raw)?,
                verified_count: r.try_get("verified_count").map_err(db_err)?,
                is_complete: r.try_get("is_complete").map_err(db_err)?,
                blocking_count: r.try_get("blocking_count").map_err(db_err)?,
                warning_count: r.try_get("warning_count").map_err(db_err)?,
                source_digest: r.try_get("source_digest").map_err(db_err)?,
                evidence_ref: r.try_get("evidence_ref").map_err(db_err)?,
                recorded_at_ms: r.try_get("recorded_at_ms").map_err(db_err)?,
            })
        })
        .collect()
}

async fn count_tax_rows(
    conn: &mut PgConnection,
    org: &str,
    close_run_id: &str,
) -> Result<(i64, i64, i64), ProblemDetails> {
    let row = sqlx::query(
        "SELECT \
            (SELECT COUNT(*)::bigint FROM public.tax_vat_170_proportion_snap \
              WHERE org_id = $1 AND close_run_id = $2) AS vat_cnt, \
            (SELECT COUNT(*)::bigint FROM public.tax_deferred_balance_snap \
              WHERE org_id = $1 AND close_run_id = $2) AS bal_cnt, \
            (SELECT COUNT(*)::bigint FROM public.tax_deferred_item_snap \
              WHERE org_id = $1 AND close_run_id = $2) AS item_cnt",
    )
    .bind(org)
    .bind(close_run_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok((
        row.try_get("vat_cnt").map_err(db_err)?,
        row.try_get("bal_cnt").map_err(db_err)?,
        row.try_get("item_cnt").map_err(db_err)?,
    ))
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

async fn build_snapshot_from_row(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    row: &sqlx::postgres::PgRow,
    has_history: bool,
    org_cur: CurrencyCode,
) -> Result<RunSnapshotDetail, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let access = RunDetailAccess::for_ctx(ctx);
    let id: String = row.try_get("id").map_err(db_err)?;
    let status: String = row.try_get("status").map_err(db_err)?;
    let residual: i64 = row
        .try_get("pbu18_identity_residual_minor")
        .map_err(db_err)?;

    let (origin_status, schema_version, osv_raw) = if has_history {
        (
            row.try_get::<String, _>("origin_status").map_err(db_err)?,
            row.try_get::<i64, _>("schema_version").map_err(db_err)?,
            row.try_get::<Option<String>, _>("osv_snapshot_jcs")
                .map_err(db_err)?,
        )
    } else {
        (
            "LEGACY_V1_UNKNOWN".to_owned(),
            i64::from(LEGACY_CLOSE_SCHEMA_V1.parse::<u8>().unwrap_or(1)),
            None,
        )
    };
    let origin_confirmed = origin_status == CONFIRMED_ORIGIN_V2;
    let snapshot_available = origin_confirmed && osv_raw.is_some();
    let detail_allowed = snapshot_available && access.can_read_provenance;

    let mut warnings = Vec::new();
    if !origin_confirmed {
        warnings.push(LEGACY_ORIGIN_UNKNOWN.to_owned());
    }
    if !access.can_read_provenance {
        warnings.push(RESTRICTED_SCOPE_WARNING.to_owned());
    }

    let mut detail = RunSnapshotDetail {
        id: id.clone(),
        book_code: row.try_get("book_code").map_err(db_err)?,
        posting_period: row.try_get("posting_period").map_err(db_err)?,
        is_year_reformation: row.try_get("is_year_reformation").map_err(db_err)?,
        license_admission_epoch: row.try_get("license_admission_epoch").map_err(db_err)?,
        financial_fingerprint: row.try_get("input_fingerprint").map_err(db_err)?,
        superseded_run_id: row.try_get("superseded_run_id").map_err(db_err)?,
        status: status.clone(),
        started_at: row.try_get("started_at").map_err(db_err)?,
        completed_at: row.try_get("completed_at").map_err(db_err)?,
        pbu18_rounded_terms_count: row.try_get("pbu18_rounded_terms_count").map_err(db_err)?,
        pbu18_identity_residual: WireMoney::new(residual, org_cur),
        origin_status,
        schema_version,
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
        let cur_raw: Option<String> = row.try_get("currency_code").map_err(db_err)?;
        let cur = parse_currency(cur_raw.as_deref(), org_cur)?;
        let budget_plan_minor: Option<i64> = row.try_get("budget_plan_minor").map_err(db_err)?;
        let budget_actual_minor: Option<i64> =
            row.try_get("budget_actual_minor").map_err(db_err)?;
        let budget_variance_minor: Option<i64> =
            row.try_get("budget_variance_minor").map_err(db_err)?;
        let warning_acks_raw: Option<String> = row.try_get("warning_acks_jcs").map_err(db_err)?;
        let source_versions_raw: Option<String> =
            row.try_get("source_versions_jcs").map_err(db_err)?;
        let emitted_raw: Option<String> = row.try_get("emitted_entry_ids_jcs").map_err(db_err)?;
        let reversed_raw: Option<String> = row.try_get("reversed_entry_ids_jcs").map_err(db_err)?;
        let receipt_raw: Option<String> = row.try_get("receipt_jcs").map_err(db_err)?;

        let source_versions = parse_opt_json(source_versions_raw)?;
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
        let mut receipt_v2 = receipt_raw
            .map(|raw| serde_json::from_str::<CloseReceiptV2>(&raw))
            .transpose()
            .map_err(db_err)?;
        if let Some(ref mut rec) = receipt_v2 {
            rec.status = match status.as_str() {
                "RUNNING" => aifina_ledger::domain::month_close::CloseRunStatus::Running,
                "SUCCEEDED" => aifina_ledger::domain::month_close::CloseRunStatus::Succeeded,
                "SUPERSEDED" => aifina_ledger::domain::month_close::CloseRunStatus::Superseded,
                "FAILED_ROLLED_BACK" => {
                    aifina_ledger::domain::month_close::CloseRunStatus::FailedRolledBack
                }
                other => return Err(db_err(format!("unknown close run status: {other}"))),
            };
        }

        detail.attempt_receipt_id = row.try_get("attempt_receipt_id").map_err(db_err)?;
        detail.intent_key = row.try_get("intent_key").map_err(db_err)?;
        detail.body_digest = row.try_get("body_digest").map_err(db_err)?;
        detail.composite_input_digest = row.try_get("composite_input_digest").map_err(db_err)?;
        detail.author_id = row.try_get("actor_id").map_err(db_err)?;
        detail.permission_epoch = row.try_get("permission_epoch").map_err(db_err)?;
        detail.policy_version = row.try_get("policy_version").map_err(db_err)?;
        detail.period_lock_epoch = row.try_get("period_lock_epoch").map_err(db_err)?;
        detail.budget_version = row.try_get("budget_version").map_err(db_err)?;
        detail.budget_plan = budget_plan_minor.map(|m| WireMoney::new(m, cur));
        detail.budget_actual = budget_actual_minor.map(|m| WireMoney::new(m, cur));
        detail.budget_variance = budget_variance_minor.map(|m| WireMoney::new(m, cur));
        detail.readiness_snapshot_digest =
            row.try_get("readiness_snapshot_digest").map_err(db_err)?;
        detail.outcome_kind = row.try_get("outcome_kind").map_err(db_err)?;
        detail.recorded_at_ms = row.try_get("recorded_at_ms").map_err(db_err)?;
        detail.warning_acks = parse_opt_json(warning_acks_raw)?;
        detail.source_versions = source_versions;
        detail.late_posting_links = late_posting_links;
        detail.emitted_entry_ids = parse_opt_string_vec(emitted_raw)?;
        detail.reversed_entry_ids = parse_opt_string_vec(reversed_raw)?;
        detail.osv_snapshot = if access.can_read_osv {
            parse_opt_json(osv_raw)?
        } else {
            None
        };
        detail.receipt_v2 = receipt_v2;
        if access.can_read_sources {
            detail.source_snapshots = load_source_snapshots(conn, org, &id).await?;
        }
    }

    if access.can_read_tax_details {
        let (vat_cnt, bal_cnt, item_cnt) = count_tax_rows(conn, org, &id).await?;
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
pub async fn load_run_snapshot_by_id(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    filter: RunSnapshotFilter<'_>,
) -> Result<RunSnapshotDetail, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let org_cur = load_org_currency(conn, org).await?;
    let has_history = has_history_tables(conn).await?;
    let sql = if has_history {
        format!(
            "SELECT {RUN_WITH_RECEIPT_COLUMNS} \
             FROM public.fin_month_close_run r \
             LEFT JOIN public.fin_month_close_attempt_receipt a \
               ON a.org_id = r.org_id AND a.close_run_id = r.id \
             WHERE r.org_id = $1 AND r.book_code = $2 AND r.posting_period = $3 AND r.id = $4"
        )
    } else {
        format!(
            "SELECT {RUN_HEADER_COLUMNS} \
             FROM public.fin_month_close_run r \
             WHERE r.org_id = $1 AND r.book_code = $2 AND r.posting_period = $3 AND r.id = $4"
        )
    };
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(org)
        .bind(filter.book_code.as_str())
        .bind(filter.posting_period)
        .bind(filter.close_run_id.as_str())
        .fetch_optional(&mut *conn)
        .await
        .map_err(db_err)?;
    let Some(row) = row else {
        return Err(close_run_not_found(&format!(
            "{}/{}/{}",
            filter.book_code.as_str(),
            filter.posting_period,
            filter.close_run_id.as_str()
        )));
    };
    build_snapshot_from_row(conn, ctx, &row, has_history, org_cur).await
}

/// Loads an immutable close-run snapshot by original `intent_key` strictly within the caller's
/// current rights and `(org_id, book_code, posting_period)`.
///
/// Enforces `403` for restricted callers so probing confidential intent keys is impossible.
pub async fn load_run_snapshot_by_intent_key(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    book_code: BookScope,
    posting_period: &str,
    intent_key: &str,
) -> Result<RunSnapshotDetail, ProblemDetails> {
    if !can_read_full_close_detail(ctx) {
        return Err(close_detail_forbidden());
    }
    if !has_history_tables(conn).await? {
        return Err(close_run_not_found(&format!(
            "{}/{posting_period}/intent",
            book_code.as_str()
        )));
    }
    let org = ctx.org_id.as_str();
    let org_cur = load_org_currency(conn, org).await?;
    let sql = format!(
        "SELECT {RUN_WITH_RECEIPT_COLUMNS} \
         FROM public.fin_month_close_attempt_receipt a \
         JOIN public.fin_month_close_run r \
           ON r.org_id = a.org_id AND r.id = a.close_run_id \
         WHERE a.org_id = $1 AND r.book_code = $2 AND r.posting_period = $3 AND a.intent_key = $4"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(org)
        .bind(book_code.as_str())
        .bind(posting_period)
        .bind(intent_key)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db_err)?;
    let Some(row) = row else {
        return Err(close_run_not_found(&format!(
            "{}/{posting_period}/intent",
            book_code.as_str()
        )));
    };
    build_snapshot_from_row(conn, ctx, &row, true, org_cur).await
}

/// Loads a confirmed immutable snapshot by ID and fails closed (`403` / `409`) if the caller
/// lacks detail scope or if the run lacks a persisted `CONFIRMED_V2` snapshot.
pub async fn require_confirmed_run_snapshot_by_id(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    filter: RunSnapshotFilter<'_>,
) -> Result<RunSnapshotDetail, ProblemDetails> {
    if !can_read_full_close_detail(ctx) {
        return Err(close_detail_forbidden());
    }
    let detail = load_run_snapshot_by_id(conn, ctx, filter).await?;
    if !detail.snapshot_available {
        return Err(close_run_snapshot_missing(&detail.id));
    }
    Ok(detail)
}

/// Extended close-run query scoped by `(org_id, book_code, posting_period, optional id)`.
/// Returns JSON with `originMetadataAvailable` and per-run provenance + `detailAccess`.
pub async fn query_runs_by_scope(
    conn: &mut PgConnection,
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
        )
        .await?;
        let has_history = has_history_tables(conn).await?;
        return Ok(json!({
            "originMetadataAvailable": has_history,
            "runs": [detail],
        }));
    }
    let org = ctx.org_id.as_str();
    let org_cur = load_org_currency(conn, org).await?;
    let has_history = has_history_tables(conn).await?;
    let sql = if has_history {
        format!(
            "SELECT {RUN_WITH_RECEIPT_COLUMNS} \
             FROM public.fin_month_close_run r \
             LEFT JOIN public.fin_month_close_attempt_receipt a \
               ON a.org_id = r.org_id AND a.close_run_id = r.id \
             WHERE r.org_id = $1 AND r.book_code = $2 AND r.posting_period = $3 \
             ORDER BY r.started_at ASC, r.id ASC"
        )
    } else {
        format!(
            "SELECT {RUN_HEADER_COLUMNS} \
             FROM public.fin_month_close_run r \
             WHERE r.org_id = $1 AND r.book_code = $2 AND r.posting_period = $3 \
             ORDER BY r.started_at ASC, r.id ASC"
        )
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(org)
        .bind(book_code.as_str())
        .bind(posting_period)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(build_snapshot_from_row(conn, ctx, row, has_history, org_cur).await?);
    }
    Ok(json!({
        "originMetadataAvailable": has_history,
        "runs": items,
    }))
}
