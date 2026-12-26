//! Transactional SQLite 3.54+ STRICT single-writer (`BEGIN IMMEDIATE`) confirmed month-close
//! execution, predecessor superseding, budget-revision verification as of date, WORM receipt
//! and snapshot persistence, and idempotent `D1` late-document decision helpers (`J06e`).

use aifina_core::{
    CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ledger::application::month_close_admission::{
    CloseAdmissionOutcome, CloseAdmissionRejection, CloseIntakeGate, ConfirmedMonthCloseInput,
};
use aifina_ledger::application::month_close_dag::MonthCloseDagOrchestrator;
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::consent::{
    CloseConfirmationV2, CloseReceiptV2, LEGACY_CLOSE_SCHEMA_V1, LEGACY_ORIGIN_UNKNOWN,
    reject_incompatible_write_version,
};
use aifina_ledger::domain::month_close::readiness::{
    AggregatedMonthCloseReadiness, ProviderReadinessSnapshot, ProviderState, ReadBoundary,
    ReadinessAggregationInput, ReadinessPermissions, ReadinessProviderKind,
};
use aifina_ledger::domain::month_close::{
    CloseRunStatus, MonthCloseFingerprintInput, period_end_date,
};
use aifina_ledger::ports::month_close::{CloseRunOutcomeKind, MonthCloseRepository};
use aifina_treasury::adapters::sql::treasury_requests::{
    PLAN_FACT as BUDGET_PLAN_FACT_QUERY, query as query_treasury_budget,
};
use futures_util::FutureExt;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};

use super::db_err;
use super::history::{ConfirmedAttemptReceiptInput, record_confirmed_attempt_receipt};
use crate::adapters::settlement::SqliteSettlementRepository;
use crate::adapters::tax::transaction::Transaction;

/// Optional live budget-revision binding verified against `trs_budget_revision` inside the
/// active SQLite `BEGIN IMMEDIATE` writer transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetVerificationBinding {
    /// Target `trs_bdds_limit.id`.
    pub limit_id: PrefixedUlid,
    /// Explicit revision number to verify; if `None`, derived from `budget_version` (`v<N>`) or latest for period.
    pub revision_no: Option<i64>,
    /// Optional civil timestamp (epoch ms) verified against `confirmation.posting_period`.
    pub as_of_epoch_ms: Option<i64>,
    /// Fixed organization timezone offset in minutes paired with `as_of_epoch_ms`.
    pub org_tz_offset_minutes: Option<i32>,
}

/// Verified budget revision row loaded inside the single-writer transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBudgetRevision {
    /// Revision primary key (`rev_...` / `trs_budget_revision.id`).
    pub revision_id: String,
    /// Monotonic revision number.
    pub revision_no: i64,
    /// Budget period month (`YYYY-MM`).
    pub period_month: String,
    /// Plan ceiling in minor units.
    pub plan_limit_minor: i64,
    /// ISO 4217 currency code.
    pub currency_code: String,
}

/// Full transactional request for SQLite confirmed month-close execution (`J06e`).
pub struct SqliteConfirmedCloseRequest<'a> {
    /// Rollback intake gate; when closed, rejects writes while keeping reads available.
    pub intake_gate: CloseIntakeGate,
    /// Explicit v2 caller confirmation.
    pub confirmation: CloseConfirmationV2,
    /// Active policy/context version (`p7`, `p8`, ...).
    pub current_policy_version: &'a str,
    /// Separated J03 caller permissions.
    pub permissions: ReadinessPermissions,
    /// Period lock epoch observed during readiness inspection.
    pub expected_period_epoch: i64,
    /// Optional confirmed external import boundary checked under writer lock.
    pub confirmed_import_boundary: Option<ReadBoundary>,
    /// Live multi-source readiness input evaluated under writer lock before fast-return.
    pub readiness_input: ReadinessAggregationInput<'a>,
    /// Optional live budget revision binding checked against `trs_budget_revision`.
    pub budget_binding: Option<BudgetVerificationBinding>,
    /// Captured license admission epoch (`>= 1`).
    pub license_admission_epoch: Option<i64>,
    /// Authorization permission epoch (`>= 1`).
    pub permission_epoch: i64,
    /// Execution timestamp (UTC epoch ms).
    pub now_ms: i64,
}

/// Durable result of [`execute_confirmed_month_close_sqlite`] inside the caller's transaction.
#[derive(Debug, Clone)]
pub struct SqliteConfirmedCloseResult {
    /// Admission outcome (`Executed`, `ReplayedStored`, or `NoopCurrent`).
    pub outcome: CloseAdmissionOutcome,
    /// Inserted `fin_month_close_attempt_receipt.id` when `Executed`.
    pub attempt_receipt_id: Option<PrefixedUlid>,
    /// Exact reversal journal entry IDs posted for the superseded predecessor run.
    pub reversed_entry_ids: Vec<String>,
    /// Canonical JCS trial-balance snapshot captured inside the commit transaction.
    pub osv_snapshot_jcs: Option<String>,
    /// Late-document posting link IDs (`mcl_...`) bound into this close run's provenance.
    pub linked_late_posting_ids: Vec<String>,
    /// Verified budget revision metadata when `budget_binding` was supplied.
    pub verified_budget: Option<VerifiedBudgetRevision>,
}

fn ensure_sha256_prefix(digest: &str) -> String {
    if digest.starts_with("sha256:") {
        digest.to_owned()
    } else {
        format!("sha256:{digest}")
    }
}

fn parse_status(raw: &str) -> Result<CloseRunStatus, ProblemDetails> {
    match raw {
        "RUNNING" => Ok(CloseRunStatus::Running),
        "SUCCEEDED" => Ok(CloseRunStatus::Succeeded),
        "SUPERSEDED" => Ok(CloseRunStatus::Superseded),
        "FAILED_ROLLED_BACK" => Ok(CloseRunStatus::FailedRolledBack),
        other => Err(db_err(format!("unknown close run status: {other}"))),
    }
}

fn map_receipt_row(row: &Row<'_>) -> Result<CloseReceiptV2, ProblemDetails> {
    let origin_status: String = row.get("origin_status").map_err(db_err)?;
    let status = parse_status(&row.get::<_, String>("run_status").map_err(db_err)?)?;
    if origin_status == "CONFIRMED_V2" {
        let receipt_jcs: String = row.get("receipt_jcs").map_err(db_err)?;
        let mut parsed: CloseReceiptV2 = serde_json::from_str(&receipt_jcs).map_err(db_err)?;
        parsed.status = status;
        return Ok(parsed);
    }
    let close_run_id = PrefixedUlid::parse(&row.get::<_, String>("close_run_id").map_err(db_err)?)
        .map_err(db_err)?;
    let superseded_run_id = row
        .get::<_, Option<String>>("superseded_run_id")
        .map_err(db_err)?
        .map(|s| PrefixedUlid::parse(&s))
        .transpose()
        .map_err(db_err)?;
    let financial_fingerprint: String = row.get("financial_fingerprint").map_err(db_err)?;
    let org_id: String = row.get("org_id").map_err(db_err)?;
    Ok(CloseReceiptV2 {
        schema_version: LEGACY_CLOSE_SCHEMA_V1.to_owned(),
        origin_confirmed: false,
        receipt_id: format!("legacy-{close_run_id}"),
        intent_key: String::new(),
        org_id,
        body_digest: String::new(),
        composite_input_digest: String::new(),
        financial_fingerprint,
        close_run_id,
        superseded_run_id,
        status,
        outcome: CloseRunOutcomeKind::NoopAlreadyCurrent,
        policy_version: String::new(),
        budget: None,
        budget_variance: None,
        readiness_snapshot_digest: None,
        reversed_entry_count: 0,
        emitted_entry_ids: Vec::new(),
        replayed_without_new_run: false,
        refresh_required: true,
        warnings: vec![LEGACY_ORIGIN_UNKNOWN.to_owned()],
    })
}

const RECEIPT_JOIN_SQL: &str = "\
SELECT r.org_id, r.id AS close_run_id, r.status AS run_status, \
       r.input_fingerprint AS financial_fingerprint, r.superseded_run_id, \
       COALESCE(a.origin_status, 'LEGACY_V1_UNKNOWN') AS origin_status, \
       a.receipt_jcs \
FROM fin_month_close_run r \
LEFT JOIN fin_month_close_attempt_receipt a \
  ON a.org_id = r.org_id AND a.close_run_id = r.id";

/// Loads a `CloseReceiptV2` by `close_run_id` scoped strictly to `ctx.org_id`.
/// Works for `SUCCEEDED`, `SUPERSEDED`, and downgraded `LEGACY_V1_UNKNOWN` runs.
pub fn load_receipt_v2_by_run_id(
    conn: &Connection,
    ctx: &TenantCtx,
    close_run_id: &PrefixedUlid,
) -> Result<Option<CloseReceiptV2>, ProblemDetails> {
    let sql = format!("{RECEIPT_JOIN_SQL} WHERE r.org_id = ?1 AND r.id = ?2");
    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let mut rows = stmt
        .query(params![ctx.org_id.as_str(), close_run_id.as_str()])
        .map_err(db_err)?;
    match rows.next().map_err(db_err)? {
        None => Ok(None),
        Some(row) => Ok(Some(map_receipt_row(row)?)),
    }
}

/// Loads a `CloseReceiptV2` by original `intent_key` scoped strictly to `ctx.org_id`.
pub fn load_receipt_v2_by_intent_key(
    conn: &Connection,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<Option<CloseReceiptV2>, ProblemDetails> {
    let sql = format!("{RECEIPT_JOIN_SQL} WHERE a.org_id = ?1 AND a.intent_key = ?2");
    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let mut rows = stmt
        .query(params![ctx.org_id.as_str(), intent_key])
        .map_err(db_err)?;
    match rows.next().map_err(db_err)? {
        None => Ok(None),
        Some(row) => Ok(Some(map_receipt_row(row)?)),
    }
}

fn load_active_v2_receipt(
    conn: &Connection,
    ctx: &TenantCtx,
    book: BookScope,
    period: &str,
) -> Result<Option<CloseReceiptV2>, ProblemDetails> {
    let sql = format!(
        "{RECEIPT_JOIN_SQL} \
         WHERE r.org_id = ?1 AND r.book_code = ?2 AND r.posting_period = ?3 AND r.status = 'SUCCEEDED'"
    );
    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let mut rows = stmt
        .query(params![ctx.org_id.as_str(), book.as_str(), period])
        .map_err(db_err)?;
    match rows.next().map_err(db_err)? {
        None => Ok(None),
        Some(row) => {
            let receipt = map_receipt_row(row)?;
            Ok(receipt.origin_confirmed.then_some(receipt))
        }
    }
}

fn verify_budget_revision_as_of_date(
    conn: &Connection,
    ctx: &TenantCtx,
    confirmation: &CloseConfirmationV2,
    binding: &BudgetVerificationBinding,
) -> Result<VerifiedBudgetRevision, ProblemDetails> {
    let confirmed_rev_no = confirmation
        .budget
        .budget_version
        .strip_prefix('v')
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n >= 1 && format!("v{n}") == confirmation.budget.budget_version)
        .ok_or_else(|| {
            aifina_core::problem_from_code(
                "aifina.ledger.invalid_budget_version",
                format!(
                    "budget_version `{}` must follow canonical `v<N>` format (N >= 1)",
                    confirmation.budget.budget_version
                ),
            )
            .with_status(422)
        })?;
    if let Some(bound_no) = binding.revision_no
        && bound_no != confirmed_rev_no
    {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.budget_version_mismatch",
            format!(
                "budget binding revision v{bound_no} does not match confirmed budgetVersion `{}`",
                confirmation.budget.budget_version
            ),
        )
        .with_status(409));
    }
    let mut filters = serde_json::Map::new();
    filters.insert("limitId".into(), json!(binding.limit_id.as_str()));
    filters.insert(
        "periodMonth".into(),
        json!(confirmation.posting_period.as_str()),
    );
    filters.insert("revisionNo".into(), json!(confirmed_rev_no));
    match (binding.as_of_epoch_ms, binding.org_tz_offset_minutes) {
        (Some(ms), Some(off)) => {
            filters.insert("asOfEpochMs".into(), json!(ms));
            filters.insert("orgTzOffsetMinutes".into(), json!(off));
        }
        (None, None) => {}
        _ => {
            return Err(aifina_core::problem_from_code(
                "aifina.validation.invalid_payload",
                "asOfEpochMs and orgTzOffsetMinutes must both be provided or both omitted",
            )
            .with_status(422));
        }
    }
    filters.insert(
        "confirmedFact".into(),
        json!({
            "minor": confirmation.budget.actual_amount.minor.to_string(),
            "currency": confirmation.budget.actual_amount.currency.as_str(),
        }),
    );
    filters.insert("reconciliationComplete".into(), json!(true));
    let raw = query_treasury_budget(
        &mut Transaction(conn),
        ctx,
        BUDGET_PLAN_FACT_QUERY,
        &Value::Object(filters).to_string(),
    )
    .now_or_never()
    .ok_or_else(|| db_err("SQLite budget plan-fact query yielded"))??;
    let payload: Value = serde_json::from_str(&raw).map_err(db_err)?;
    let Some(sel) = payload.get("selectedRevision").filter(|v| !v.is_null()) else {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.budget_revision_not_found",
            format!(
                "no published budget revision `{}` found for limit `{}` in period `{}`",
                confirmation.budget.budget_version, binding.limit_id, confirmation.posting_period
            ),
        )
        .with_status(409));
    };
    if let Some(as_of_date) = payload.get("asOfLocalDate").and_then(Value::as_str) {
        if !as_of_date.starts_with(&confirmation.posting_period) {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.budget_period_mismatch",
                format!(
                    "budget as-of local date `{as_of_date}` does not belong to posting period `{}`",
                    confirmation.posting_period
                ),
            )
            .with_status(409));
        }
        if let (Some(start_day), Some(end_day)) = (
            sel.get("periodStartDay").and_then(Value::as_str),
            sel.get("periodEndDay").and_then(Value::as_str),
        ) && (as_of_date < start_day || as_of_date > end_day)
        {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.budget_as_of_out_of_range",
                format!(
                    "budget as-of local date `{as_of_date}` is outside revision window [{start_day}, {end_day}]"
                ),
            )
            .with_status(409));
        }
    }
    let plan_minor: i64 = sel
        .pointer("/planLimit/minor")
        .and_then(Value::as_str)
        .ok_or_else(|| db_err("missing planLimit.minor in budget plan-fact projection"))?
        .parse()
        .map_err(db_err)?;
    let currency_code = sel
        .pointer("/planLimit/currency")
        .and_then(Value::as_str)
        .ok_or_else(|| db_err("missing planLimit.currency in budget plan-fact projection"))?
        .to_owned();
    let rev = VerifiedBudgetRevision {
        revision_id: sel
            .get("revisionId")
            .and_then(Value::as_str)
            .ok_or_else(|| db_err("missing revisionId"))?
            .to_owned(),
        revision_no: sel
            .get("revisionNo")
            .and_then(Value::as_i64)
            .ok_or_else(|| db_err("missing revisionNo"))?,
        period_month: sel
            .get("periodMonth")
            .and_then(Value::as_str)
            .ok_or_else(|| db_err("missing periodMonth"))?
            .to_owned(),
        plan_limit_minor: plan_minor,
        currency_code,
    };
    if format!("v{}", rev.revision_no) != confirmation.budget.budget_version {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.budget_version_mismatch",
            format!(
                "loaded budget revision v{} does not match confirmed `{}`",
                rev.revision_no, confirmation.budget.budget_version
            ),
        )
        .with_status(409));
    }
    if rev.period_month != confirmation.posting_period {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.budget_period_mismatch",
            format!(
                "budget revision period `{}` does not match posting period `{}`",
                rev.period_month, confirmation.posting_period
            ),
        )
        .with_status(409));
    }
    if rev.currency_code != confirmation.functional_currency.as_str() {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.budget_currency_mismatch",
            format!(
                "budget revision currency `{}` does not match `{}`",
                rev.currency_code, confirmation.functional_currency
            ),
        )
        .with_status(422));
    }
    if rev.plan_limit_minor != confirmation.budget.plan_amount.minor {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.budget_plan_mismatch",
            format!(
                "budget revision v{} plan {} does not match confirmed plan {}",
                rev.revision_no, rev.plan_limit_minor, confirmation.budget.plan_amount.minor
            ),
        )
        .with_status(409));
    }
    Ok(rev)
}

/// Computes the exact 64-hex financial fingerprint for `(book, period)` on SQLite
/// without modifying any ledger or close-run state.
pub fn compute_close_financial_fingerprint_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    book: BookScope,
    period: &str,
    is_year_reformation: bool,
    license_admission_epoch: Option<i64>,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    let end = period_end_date(period)?;
    let mut repo = SqliteSettlementRepository::new(conn, ctx, now_ms, String::new(), "fp-check")
        .with_license_admission_epoch(license_admission_epoch);
    let pol = repo
        .resolve_month_close_policy(book, end)
        .now_or_never()
        .ok_or_else(|| db_err("SQLite policy resolve yielded"))??;
    let b = repo
        .load_month_close_bundle(book, period, end)
        .now_or_never()
        .ok_or_else(|| db_err("SQLite close bundle load yielded"))??;
    let sub_d = jcs_sha256_hex(&b.stage_data).map_err(db_err)?;
    MonthCloseFingerprintInput {
        book_code: book,
        posting_period: period.to_owned(),
        is_year_reformation,
        regular_watermark_seq: b.regular_watermark_seq,
        regular_entry_count: b.regular_entry_count,
        quarter_vat_turnover: b.quarter_vat_turnover,
        pack_sha256: pol.pack_sha256,
        rule_snapshot_hash: pol.rule_snapshot_hash,
        coa_profile_sha256: b.coa_profile_sha256,
        fx_rates_digest: b.fx_rates_digest,
        payroll_register_digest: b.payroll.register_version_digest,
        subledger_inputs_digest: sub_d,
    }
    .compute_sha256()
}

/// Evaluates read-only multi-source month-close readiness on SQLite.
pub fn compute_close_readiness_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    input: ReadinessAggregationInput<'_>,
    license_admission_epoch: Option<i64>,
    now_ms: i64,
) -> Result<AggregatedMonthCloseReadiness, ProblemDetails> {
    let mut repo =
        SqliteSettlementRepository::new(conn, ctx, now_ms, String::new(), "readiness-check")
            .with_license_admission_epoch(license_admission_epoch);
    MonthCloseDagOrchestrator::new(&mut repo)
        .readiness_readonly(input)
        .now_or_never()
        .ok_or_else(|| db_err("SQLite readiness evaluation yielded"))?
}

fn compute_osv_snapshot_jcs(
    conn: &Connection,
    org_id: &str,
    book: BookScope,
    period: &str,
    cur: CurrencyCode,
) -> Result<String, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT av.code, \
                    COALESCE(SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE 0 END), 0) AS dr, \
                    COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE 0 END), 0) AS cr, \
                    COALESCE(SUM(CASE WHEN l.side = 'debit' AND e.close_run_id IS NULL THEN l.base_amount_minor ELSE 0 END), 0) AS reg_dr, \
                    COALESCE(SUM(CASE WHEN l.side = 'credit' AND e.close_run_id IS NULL THEN l.base_amount_minor ELSE 0 END), 0) AS reg_cr \
             FROM fin_journal_line l \
             JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id \
             JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id \
             WHERE l.org_id = ?1 AND e.book_code = ?2 AND e.posting_period = ?3 \
             GROUP BY av.code ORDER BY av.code",
        )
        .map_err(db_err)?;
    let mut rows = stmt
        .query(params![org_id, book.as_str(), period])
        .map_err(db_err)?;
    let mut accounts = Vec::new();
    while let Some(r) = rows.next().map_err(db_err)? {
        let code: String = r.get("code").map_err(db_err)?;
        let dr: i64 = r.get("dr").map_err(db_err)?;
        let cr: i64 = r.get("cr").map_err(db_err)?;
        let reg_dr: i64 = r.get("reg_dr").map_err(db_err)?;
        let reg_cr: i64 = r.get("reg_cr").map_err(db_err)?;
        accounts.push(json!({
            "accountCode": code,
            "debit": WireMoney::new(dr, cur),
            "credit": WireMoney::new(cr, cur),
            "regularDebit": WireMoney::new(reg_dr, cur),
            "regularCredit": WireMoney::new(reg_cr, cur),
        }));
    }
    canonicalize_jcs_string(&json!({
        "bookCode": book.as_str(),
        "postingPeriod": period,
        "currency": cur.as_str(),
        "accounts": accounts,
    }))
    .map_err(db_err)
}

const fn source_kind_for(provider: ReadinessProviderKind) -> &'static str {
    match provider {
        ReadinessProviderKind::LedgerPrecheck => "LEDGER_PRECHECK",
        ReadinessProviderKind::DocumentDrafts => "PRIMARY_DRAFT",
        ReadinessProviderKind::SubledgerImport => "IMPORT_RECON",
        ReadinessProviderKind::ShiftHandover => "EXPECTED_SHIFT",
        ReadinessProviderKind::PostingBatch => "CONFIRMED_BATCH",
        ReadinessProviderKind::OriginalMatching => "ORIGINAL_PAIR",
        ReadinessProviderKind::ExternalExchange => "EXTERNAL_EXCHANGE",
    }
}

fn persist_source_snaps(
    conn: &Connection,
    ctx: &TenantCtx,
    close_run_id: &PrefixedUlid,
    providers: &[ProviderReadinessSnapshot],
    budget_version: &str,
    policy_version: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    for p in providers {
        let id = PrefixedUlid::generate("mcs").map_err(db_err)?;
        let boundary_jcs = canonicalize_jcs_string(&p.boundary).map_err(db_err)?;
        let src_digest = ensure_sha256_prefix(&jcs_sha256_hex(p).map_err(db_err)?);
        let (is_complete, blocking_count, warning_count) = match &p.state {
            ProviderState::ConfirmedZero | ProviderState::Clear => (true, 0_i64, 0_i64),
            ProviderState::HasFindings {
                blocking_count,
                warning_count,
            } => (
                p.boundary.page_complete,
                i64::from(*blocking_count),
                i64::from(*warning_count),
            ),
            _ => (false, 1, 0),
        };
        let verified_count = is_complete.then_some(i64::try_from(p.count).map_err(db_err)?);
        conn.execute(
            "INSERT INTO fin_month_close_source_snap \
             (id, org_id, close_run_id, source_kind, source_version, read_boundary_jcs, \
              verified_count, is_complete, blocking_count, warning_count, source_digest, \
              evidence_ref, recorded_at_ms) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                id.as_str(),
                ctx.org_id.as_str(),
                close_run_id.as_str(),
                source_kind_for(p.provider),
                &p.boundary.snapshot_version,
                &boundary_jcs,
                verified_count,
                i64::from(is_complete),
                blocking_count,
                warning_count,
                &src_digest,
                p.case_ref.as_deref(),
                now_ms,
            ],
        )
        .map_err(db_err)?;
    }
    for (kind, ver) in [
        ("BUDGET_SLICE", budget_version),
        ("POLICY_PACK", policy_version),
    ] {
        let id = PrefixedUlid::generate("mcs").map_err(db_err)?;
        let src_digest = ensure_sha256_prefix(
            &jcs_sha256_hex(&json!({"kind": kind, "version": ver})).map_err(db_err)?,
        );
        conn.execute(
            "INSERT INTO fin_month_close_source_snap \
             (id, org_id, close_run_id, source_kind, source_version, read_boundary_jcs, \
              verified_count, is_complete, blocking_count, warning_count, source_digest, \
              evidence_ref, recorded_at_ms) \
             VALUES (?1,?2,?3,?4,?5,NULL,1,1,0,0,?6,NULL,?7)",
            params![
                id.as_str(),
                ctx.org_id.as_str(),
                close_run_id.as_str(),
                kind,
                ver,
                &src_digest,
                now_ms,
            ],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

/// Executes a confirmed month-close inside the caller's single-writer SQLite `BEGIN IMMEDIATE`
/// transaction, verifying the budget revision on date and atomically persisting the WORM attempt
/// receipt, source snapshots, reversal IDs, OSV snapshot, and late-doc links.
pub fn execute_confirmed_month_close_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    req: SqliteConfirmedCloseRequest<'_>,
) -> Result<SqliteConfirmedCloseResult, CloseAdmissionRejection> {
    crate::adapters::settlement::locks::verify_writer_lock(conn)?;

    if let CloseIntakeGate::Closed { reason } = &req.intake_gate {
        return Err(CloseAdmissionRejection::from_problem(
            aifina_core::problem_from_code(
                "aifina.ledger.close_intake_closed",
                format!("month-close command intake is closed: {reason}"),
            )
            .with_status(503),
        ));
    }
    reject_incompatible_write_version(&req.confirmation.schema_version)?;

    let org = ctx.org_id.as_str();
    if req.confirmation.org_id != org || req.confirmation.actor_id != ctx.actor_id.as_str() {
        return Err(aifina_core::problem_from_code(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_ACTOR_OR_ORG_MISMATCH",
        )
        .with_status(403)
        .into());
    }
    if !req.permissions.can_run_close {
        return Err(aifina_core::problem_from_code(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_RUN_PERMISSION_REQUIRED",
        )
        .with_status(403)
        .into());
    }

    let book = req.confirmation.book_code;
    let period = req.confirmation.posting_period.clone();
    if !matches!(book, BookScope::Rsbu | BookScope::Mgmt) {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.invalid_book_scope",
            "RSBU/MGMT only",
        )
        .with_status(422)
        .into());
    }
    if req.confirmation.is_year_reformation && !period.ends_with("-12") {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.year_reformation_requires_december",
            "Dec only",
        )
        .with_status(422)
        .into());
    }
    if req.confirmation.intent_key.trim().is_empty() {
        return Err(aifina_core::problem_from_code(
            "aifina.validation.invalid_payload",
            "intentKey must be non-empty",
        )
        .with_status(422)
        .into());
    }
    let _ = period_end_date(&period)?;
    let body_digest_raw = req.confirmation.body_digest()?;

    // Exact replay by intent_key runs BEFORE budget/as-of verification and BEFORE the DAG
    // so post-commit retries after month rollover return ReplayedStored with 0 DB mutations.
    if let Some(existing) = load_receipt_v2_by_intent_key(conn, ctx, &req.confirmation.intent_key)?
    {
        if existing.org_id != org {
            return Err(aifina_core::problem_from_code(
                "aifina.auth.permission_denied",
                "ERR_CLOSE_RECEIPT_ORG_MISMATCH",
            )
            .with_status(403)
            .into());
        }
        if !existing.origin_confirmed {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.legacy_origin_unknown",
                "historical v1 run lacks verified metadata; read-only receipt remains available",
            )
            .with_status(409)
            .into());
        }
        if existing.body_digest != body_digest_raw {
            return Err(aifina_core::problem_from_code(
                "aifina.idempotency.payload_mismatch",
                "reused intentKey carries a different confirmation payload",
            )
            .with_status(409)
            .into());
        }
        let mut replayed = existing;
        replayed.replayed_without_new_run = true;
        return Ok(SqliteConfirmedCloseResult {
            outcome: CloseAdmissionOutcome::ReplayedStored {
                receipt: Box::new(replayed),
            },
            attempt_receipt_id: None,
            reversed_entry_ids: Vec::new(),
            osv_snapshot_jcs: None,
            linked_late_posting_ids: Vec::new(),
            verified_budget: None,
        });
    }

    let verified_budget = match &req.budget_binding {
        Some(binding) => Some(verify_budget_revision_as_of_date(
            conn,
            ctx,
            &req.confirmation,
            binding,
        )?),
        None => None,
    };

    conn.execute_batch("SAVEPOINT aifina_mc_confirmed")
        .map_err(db_err)?;
    match execute_confirmed_month_close_sqlite_write(
        conn,
        ctx,
        req,
        book,
        period,
        body_digest_raw,
        verified_budget,
    ) {
        Ok(val) => {
            conn.execute_batch("RELEASE SAVEPOINT aifina_mc_confirmed")
                .map_err(db_err)?;
            Ok(val)
        }
        Err(err) => {
            let _ = conn.execute_batch(
                "ROLLBACK TO SAVEPOINT aifina_mc_confirmed; RELEASE SAVEPOINT aifina_mc_confirmed;",
            );
            Err(err)
        }
    }
}

fn execute_confirmed_month_close_sqlite_write(
    conn: &Connection,
    ctx: &TenantCtx,
    req: SqliteConfirmedCloseRequest<'_>,
    book: BookScope,
    period: String,
    body_digest_raw: String,
    verified_budget: Option<VerifiedBudgetRevision>,
) -> Result<SqliteConfirmedCloseResult, CloseAdmissionRejection> {
    let org = ctx.org_id.as_str();
    let active_receipt = load_active_v2_receipt(conn, ctx, book, &period)?;
    let intent_key = req.confirmation.intent_key.clone();
    let warning_acks_jcs = (!req.confirmation.warning_acknowledgements.is_empty())
        .then(|| canonicalize_jcs_string(&req.confirmation.warning_acknowledgements))
        .transpose()
        .map_err(db_err)?;
    let budget_ref = req.confirmation.budget.clone();
    let is_year_reformation = req.confirmation.is_year_reformation;
    let currency = req.confirmation.functional_currency;

    let confirmed_input = ConfirmedMonthCloseInput {
        intake_gate: req.intake_gate,
        confirmation: req.confirmation,
        caller_org: org,
        caller_actor: ctx.actor_id.as_str(),
        current_policy_version: req.current_policy_version,
        permissions: req.permissions,
        expected_period_epoch: req.expected_period_epoch,
        existing_by_key: None,
        active_receipt: active_receipt.as_ref(),
        confirmed_import_boundary: req.confirmed_import_boundary,
        readiness_input: req.readiness_input,
    };

    let outcome = {
        let mut repo = SqliteSettlementRepository::new(
            conn,
            ctx,
            req.now_ms,
            body_digest_raw.clone(),
            &intent_key,
        )
        .with_license_admission_epoch(req.license_admission_epoch);
        MonthCloseDagOrchestrator::new(&mut repo)
            .execute_confirmed(confirmed_input, req.now_ms)
            .now_or_never()
            .ok_or_else(|| db_err("SQLite confirmed month-close operation yielded"))??
    };

    let CloseAdmissionOutcome::Executed {
        ref receipt,
        ref readiness,
    } = outcome
    else {
        return Ok(SqliteConfirmedCloseResult {
            outcome,
            attempt_receipt_id: None,
            reversed_entry_ids: Vec::new(),
            osv_snapshot_jcs: None,
            linked_late_posting_ids: Vec::new(),
            verified_budget,
        });
    };

    let reversed_entry_ids: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT id FROM fin_journal_entry \
                 WHERE org_id = ?1 AND close_run_id = ?2 AND reversal_of_id IS NOT NULL \
                 ORDER BY id",
            )
            .map_err(db_err)?;
        stmt.query_map(params![org, receipt.close_run_id.as_str()], |r| {
            r.get::<_, String>("id")
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?
    };

    let (linked_late_posting_ids, late_links_json) = {
        let mut stmt = conn
            .prepare(
                "SELECT id, decision_id, document_id, external_part_key, entry_id, posting_group_id, net_amount_minor \
                 FROM fin_late_doc_posting_link \
                 WHERE org_id = ?1 AND book_code = ?2 AND target_period = ?3 \
                 ORDER BY posted_at_ms ASC, id ASC",
            )
            .map_err(db_err)?;
        let mut rows = stmt
            .query(params![org, book.as_str(), &period])
            .map_err(db_err)?;
        let mut ids = Vec::new();
        let mut items = Vec::new();
        while let Some(r) = rows.next().map_err(db_err)? {
            let link_id: String = r.get("id").map_err(db_err)?;
            ids.push(link_id.clone());
            items.push(json!({
                "linkId": link_id,
                "decisionId": r.get::<_, String>("decision_id").map_err(db_err)?,
                "documentId": r.get::<_, String>("document_id").map_err(db_err)?,
                "externalPartKey": r.get::<_, String>("external_part_key").map_err(db_err)?,
                "entryId": r.get::<_, String>("entry_id").map_err(db_err)?,
                "postingGroupId": r.get::<_, String>("posting_group_id").map_err(db_err)?,
                "netAmount": WireMoney::new(r.get("net_amount_minor").map_err(db_err)?, currency),
            }));
        }
        (ids, items)
    };

    let osv_snapshot_jcs = compute_osv_snapshot_jcs(conn, org, book, &period, currency)?;
    let emitted_ids: Vec<&str> = receipt
        .emitted_entry_ids
        .iter()
        .map(aifina_core::JournalEntryId::as_str)
        .collect();
    let emitted_entry_ids_jcs = canonicalize_jcs_string(&emitted_ids).map_err(db_err)?;
    let reversed_entry_ids_jcs = canonicalize_jcs_string(&reversed_entry_ids).map_err(db_err)?;
    let source_versions_jcs = canonicalize_jcs_string(&json!({
        "policyVersion": req.current_policy_version,
        "budgetVersion": budget_ref.budget_version,
        "budgetRevisionId": verified_budget.as_ref().map(|b| &b.revision_id),
        "budgetRevisionNo": verified_budget.as_ref().map(|b| b.revision_no),
        "latePostingLinks": late_links_json,
    }))
    .map_err(db_err)?;
    let receipt_jcs = receipt.to_jcs()?;
    let attempt_receipt_id = PrefixedUlid::generate("mch").map_err(db_err)?;
    let outcome_kind = if receipt.superseded_run_id.is_some() {
        "SUPERSEDED_AND_REEXECUTED"
    } else {
        "EXECUTED_FRESH"
    };
    let body_digest = ensure_sha256_prefix(&receipt.body_digest);
    let composite_digest = ensure_sha256_prefix(&receipt.composite_input_digest);
    let readiness_digest = ensure_sha256_prefix(
        receipt
            .readiness_snapshot_digest
            .as_deref()
            .unwrap_or(&readiness.readiness.snapshot_digest),
    );
    let receipt_input = ConfirmedAttemptReceiptInput {
        id: &attempt_receipt_id,
        close_run_id: &receipt.close_run_id,
        book_code: book.as_str(),
        posting_period: &period,
        is_year_reformation,
        intent_key: &receipt.intent_key,
        body_digest: &body_digest,
        composite_input_digest: &composite_digest,
        financial_fingerprint: &receipt.financial_fingerprint,
        actor_id: ctx.actor_id.as_str(),
        permission_epoch: req.permission_epoch.max(1),
        policy_version: req.current_policy_version,
        period_lock_epoch: req.expected_period_epoch.max(1),
        superseded_run_id: receipt.superseded_run_id.as_ref(),
        budget_version: &budget_ref.budget_version,
        currency_code: currency.as_str(),
        budget_plan_minor: budget_ref.plan_amount.minor,
        budget_actual_minor: budget_ref.actual_amount.minor,
        readiness_snapshot_digest: &readiness_digest,
        warning_acks_jcs: warning_acks_jcs.as_deref(),
        source_versions_jcs: &source_versions_jcs,
        emitted_entry_ids_jcs: &emitted_entry_ids_jcs,
        reversed_entry_ids_jcs: &reversed_entry_ids_jcs,
        osv_snapshot_jcs: &osv_snapshot_jcs,
        outcome_kind,
        receipt_jcs: &receipt_jcs,
        recorded_at_ms: req.now_ms,
    };
    record_confirmed_attempt_receipt(conn, ctx, &receipt_input)?;
    persist_source_snaps(
        conn,
        ctx,
        &receipt.close_run_id,
        &readiness.readiness.providers,
        &budget_ref.budget_version,
        req.current_policy_version,
        req.now_ms,
    )?;

    Ok(SqliteConfirmedCloseResult {
        outcome,
        attempt_receipt_id: Some(attempt_receipt_id),
        reversed_entry_ids,
        osv_snapshot_jcs: Some(osv_snapshot_jcs),
        linked_late_posting_ids,
        verified_budget,
    })
}

/// Input for idempotent persistence of a separated `D1` late-document date decision.
#[derive(Debug, Clone)]
pub struct LateDocDateDecisionInput<'a> {
    /// Decision identifier (`drf_...`).
    pub id: &'a PrefixedUlid,
    /// Book scope (`RSBU` / `MGMT`).
    pub book_code: &'a str,
    /// Document identifier.
    pub document_id: &'a PrefixedUlid,
    /// External part key (e.g. shift key `shift-S`).
    pub external_part_key: &'a str,
    /// Economic date (`YYYY-MM-DD`).
    pub economic_date: &'a str,
    /// Receipt date (`YYYY-MM-DD`).
    pub received_on: &'a str,
    /// Selected accounting date (`YYYY-MM-DD`).
    pub selected_date: &'a str,
    /// Target posting period (`YYYY-MM`).
    pub target_period: &'a str,
    /// Unique `D1` idempotency / intent key.
    pub intent_key: &'a str,
    /// `sha256:...` body digest.
    pub body_digest: &'a str,
    /// Policy version (`p7`, ...).
    pub policy_version: &'a str,
    /// Explicit business reason.
    pub reason: &'a str,
    /// Period lock epoch (`>= 1`).
    pub expected_period_epoch: i64,
    /// Document revision label.
    pub expected_document_version: &'a str,
    /// Currency code (`RUB`, ...).
    pub currency_code: &'a str,
    /// Non-zero signed amount in minor units.
    pub amount_minor: i64,
    /// Resolution (`admit_original_period`, `redirect_open_period`, ...).
    pub resolution: &'a str,
    /// Optional reopen approval ID.
    pub reopen_approval_id: Option<&'a PrefixedUlid>,
    /// `sha256:...` decision digest.
    pub decision_digest: &'a str,
    /// Decision timestamp (UTC epoch ms).
    pub decided_at_ms: i64,
}

/// Idempotently records a `D1` decision (`(decision_id, replayed)`) inside the caller's active
/// `BEGIN IMMEDIATE` transaction. Rejects payload drift on the same key with `409`.
pub fn record_late_doc_date_decision(
    conn: &Connection,
    ctx: &TenantCtx,
    input: &LateDocDateDecisionInput<'_>,
) -> Result<(PrefixedUlid, bool), ProblemDetails> {
    crate::adapters::settlement::locks::verify_writer_lock(conn)?;
    let body_digest = ensure_sha256_prefix(input.body_digest);
    let decision_digest = ensure_sha256_prefix(input.decision_digest);
    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT id, body_digest FROM fin_late_doc_date_decision \
             WHERE org_id = ?1 AND intent_key = ?2",
            params![ctx.org_id.as_str(), input.intent_key],
            |r| Ok((r.get("id")?, r.get("body_digest")?)),
        )
        .optional()
        .map_err(db_err)?;
    if let Some((stored_id, stored_digest)) = existing {
        if stored_digest != body_digest {
            return Err(aifina_core::problem_from_code(
                "aifina.idempotency.payload_mismatch",
                "reused D1 intent_key carries a different payload",
            )
            .with_status(409));
        }
        let id = PrefixedUlid::parse(&stored_id).map_err(db_err)?;
        return Ok((id, true));
    }
    conn.execute(
        "INSERT INTO fin_late_doc_date_decision \
         (id, org_id, book_code, document_id, external_part_key, economic_date, received_on, \
          selected_date, target_period, schema_version, intent_key, body_digest, actor_id, \
          policy_version, reason, expected_period_epoch, expected_document_version, currency_code, \
          amount_minor, resolution, reopen_approval_id, decision_digest, decided_at_ms) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,2,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)",
        params![
            input.id.as_str(),
            ctx.org_id.as_str(),
            input.book_code,
            input.document_id.as_str(),
            input.external_part_key,
            input.economic_date,
            input.received_on,
            input.selected_date,
            input.target_period,
            input.intent_key,
            &body_digest,
            ctx.actor_id.as_str(),
            input.policy_version,
            input.reason,
            input.expected_period_epoch,
            input.expected_document_version,
            input.currency_code,
            input.amount_minor,
            input.resolution,
            input.reopen_approval_id.map(PrefixedUlid::as_str),
            &decision_digest,
            input.decided_at_ms,
        ],
    )
    .map_err(db_err)?;
    Ok((input.id.clone(), false))
}
