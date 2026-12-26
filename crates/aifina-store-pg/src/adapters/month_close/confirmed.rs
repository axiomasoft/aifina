//! Transactional PostgreSQL 19 confirmed month-close execution, predecessor superseding,
//! budget-revision verification as of date, WORM receipt/snapshot persistence, and
//! idempotent `D1` late-document decision/link helpers (`J06d`).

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
    CLOSE_CONSENT_SCHEMA_V2, CloseAdmissionDecision, CloseConfirmationV2, CloseReceiptV2,
    LEGACY_CLOSE_SCHEMA_V1, LEGACY_ORIGIN_UNKNOWN, reject_incompatible_write_version,
    validate_close_confirmation,
};
use aifina_ledger::domain::month_close::precheck::PrecheckAuditEngine;
use aifina_ledger::domain::month_close::readiness::{
    AggregatedMonthCloseReadiness, MandatorySourcePorts, ProviderReadinessSnapshot, ProviderState,
    ReadBoundary, ReadinessAggregationInput, ReadinessPermissions, ReadinessProviderKind,
    aggregate_month_close_readiness,
};
use aifina_ledger::domain::month_close::{
    CloseRunStatus, MonthCloseFingerprintInput, period_end_date,
};
use aifina_ledger::domain::periods::period_lock_state_machine::PeriodLockStateMachine;
use aifina_ledger::ports::month_close::{
    CloseRunOutcomeKind, MonthCloseRepository, RunMonthCloseCommand,
};
use aifina_ledger::ports::periods::PinnedPolicyRepository;
use aifina_treasury::adapters::sql::treasury_requests::{
    PLAN_FACT as BUDGET_PLAN_FACT_QUERY, query as query_treasury_budget,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};

use super::db_err;
use super::history::{ConfirmedAttemptReceiptInput, record_confirmed_attempt_receipt};
use crate::adapters::settlement::PgSettlementRepository;
use crate::adapters::tax::transaction::Transaction;

/// Optional live budget-revision binding verified against `public.trs_budget_revision` under lock.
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

/// Verified budget revision row loaded under the period lock.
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

/// Full transactional request for PG19 confirmed month-close execution (`J06d`).
pub struct PgConfirmedCloseRequest<'a> {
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
    /// Optional confirmed external import boundary checked under lock.
    pub confirmed_import_boundary: Option<ReadBoundary>,
    /// Live multi-source readiness input evaluated under lock before fast-return.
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

/// Durable result of [`execute_confirmed_month_close_pg`] inside the caller's transaction.
#[derive(Debug, Clone)]
pub struct PgConfirmedCloseResult {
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

fn map_receipt_row(row: &sqlx::postgres::PgRow) -> Result<CloseReceiptV2, ProblemDetails> {
    let origin_status: String = row.try_get("origin_status").map_err(db_err)?;
    let status = parse_status(&row.try_get::<String, _>("run_status").map_err(db_err)?)?;
    if origin_status == "CONFIRMED_V2" {
        let receipt_jcs: String = row.try_get("receipt_jcs").map_err(db_err)?;
        let mut parsed: CloseReceiptV2 = serde_json::from_str(&receipt_jcs).map_err(db_err)?;
        parsed.status = status;
        return Ok(parsed);
    }
    let close_run_id =
        PrefixedUlid::parse(&row.try_get::<String, _>("close_run_id").map_err(db_err)?)
            .map_err(db_err)?;
    let superseded_run_id = row
        .try_get::<Option<String>, _>("superseded_run_id")
        .map_err(db_err)?
        .map(|s| PrefixedUlid::parse(&s))
        .transpose()
        .map_err(db_err)?;
    let financial_fingerprint: String = row.try_get("financial_fingerprint").map_err(db_err)?;
    let org_id: String = row.try_get("org_id").map_err(db_err)?;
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
FROM public.fin_month_close_run r \
LEFT JOIN public.fin_month_close_attempt_receipt a \
  ON a.org_id = r.org_id AND a.close_run_id = r.id";

fn require_receipt_read_scope(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    let persona = ctx
        .active_role_id
        .strip_prefix("builtin.")
        .unwrap_or(ctx.active_role_id.as_str());
    if !super::run_snapshot::can_read_full_close_detail(ctx)
        || persona.trim().is_empty()
        || matches!(persona, "revoked" | "none" | "guest")
    {
        return Err(super::run_snapshot::close_detail_forbidden());
    }
    Ok(())
}

/// Loads a `CloseReceiptV2` by `close_run_id` inside the caller's RLS transaction.
/// Works for `SUCCEEDED`, `SUPERSEDED`, and downgraded `LEGACY_V1_UNKNOWN` runs.
/// Enforces caller read scope (`403` when revoked or direction-restricted).
pub async fn load_receipt_v2_by_run_id(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    close_run_id: &PrefixedUlid,
) -> Result<Option<CloseReceiptV2>, ProblemDetails> {
    require_receipt_read_scope(ctx)?;
    let sql = format!("{RECEIPT_JOIN_SQL} WHERE r.org_id = $1 AND r.id = $2");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ctx.org_id.as_str())
        .bind(close_run_id.as_str())
        .fetch_optional(&mut *conn)
        .await
        .map_err(db_err)?;
    row.as_ref().map(map_receipt_row).transpose()
}

async fn load_receipt_v2_by_intent_key_raw(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<Option<CloseReceiptV2>, ProblemDetails> {
    let sql = format!("{RECEIPT_JOIN_SQL} WHERE a.org_id = $1 AND a.intent_key = $2");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ctx.org_id.as_str())
        .bind(intent_key)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db_err)?;
    row.as_ref().map(map_receipt_row).transpose()
}

/// Loads a `CloseReceiptV2` by original `intent_key` inside the caller's RLS transaction.
/// Enforces caller read scope (`403` when revoked or direction-restricted).
pub async fn load_receipt_v2_by_intent_key(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<Option<CloseReceiptV2>, ProblemDetails> {
    require_receipt_read_scope(ctx)?;
    load_receipt_v2_by_intent_key_raw(conn, ctx, intent_key).await
}

async fn load_active_v2_receipt(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    book: BookScope,
    period: &str,
) -> Result<Option<CloseReceiptV2>, ProblemDetails> {
    let sql = format!(
        "{RECEIPT_JOIN_SQL} \
         WHERE r.org_id = $1 AND r.book_code = $2 AND r.posting_period = $3 AND r.status = 'SUCCEEDED'"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ctx.org_id.as_str())
        .bind(book.as_str())
        .bind(period)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db_err)?;
    match row {
        None => Ok(None),
        Some(ref r) => {
            let receipt = map_receipt_row(r)?;
            Ok(receipt.origin_confirmed.then_some(receipt))
        }
    }
}

async fn verify_budget_revision_as_of_date(
    conn: &mut PgConnection,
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
    .await?;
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
    let period_start_day = sel
        .get("periodStartDay")
        .and_then(Value::as_str)
        .ok_or_else(|| db_err("missing periodStartDay"))?;
    let period_end_day = sel
        .get("periodEndDay")
        .and_then(Value::as_str)
        .ok_or_else(|| db_err("missing periodEndDay"))?;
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
        if as_of_date < period_start_day || as_of_date > period_end_day {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.budget_as_of_out_of_range",
                format!(
                    "budget as-of local date `{as_of_date}` is outside revision window [{period_start_day}, {period_end_day}]"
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

/// Computes the exact 64-hex financial fingerprint for `(book, period)` inside the caller's
/// RLS-scoped PG19 transaction without modifying any ledger or close-run state.
pub async fn compute_close_financial_fingerprint_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    book: BookScope,
    period: &str,
    is_year_reformation: bool,
    license_admission_epoch: Option<i64>,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    let end = period_end_date(period)?;
    let mut repo = PgSettlementRepository::new(conn, ctx, now_ms, String::new(), "fp-check")
        .with_license_admission_epoch(license_admission_epoch);
    let pol = repo.resolve_month_close_policy(book, end).await?;
    let b = repo.load_month_close_bundle(book, period, end).await?;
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

/// Evaluates read-only multi-source month-close readiness inside the caller's RLS transaction.
pub async fn compute_close_readiness_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    input: ReadinessAggregationInput<'_>,
    license_admission_epoch: Option<i64>,
    now_ms: i64,
) -> Result<
    aifina_ledger::domain::month_close::readiness::AggregatedMonthCloseReadiness,
    ProblemDetails,
> {
    let mut repo = PgSettlementRepository::new(conn, ctx, now_ms, String::new(), "readiness-check")
        .with_license_admission_epoch(license_admission_epoch);
    MonthCloseDagOrchestrator::new(&mut repo)
        .readiness_readonly(input)
        .await
}

async fn compute_osv_snapshot_jcs(
    conn: &mut PgConnection,
    org_id: &str,
    book: BookScope,
    period: &str,
    cur: CurrencyCode,
) -> Result<String, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT av.code, \
                COALESCE(SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE 0 END), 0)::bigint AS dr, \
                COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE 0 END), 0)::bigint AS cr, \
                COALESCE(SUM(CASE WHEN l.side = 'debit' AND e.close_run_id IS NULL THEN l.base_amount_minor ELSE 0 END), 0)::bigint AS reg_dr, \
                COALESCE(SUM(CASE WHEN l.side = 'credit' AND e.close_run_id IS NULL THEN l.base_amount_minor ELSE 0 END), 0)::bigint AS reg_cr \
         FROM public.fin_journal_line l \
         JOIN public.fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id \
         JOIN public.fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id \
         WHERE l.org_id = $1 AND e.book_code = $2 AND e.posting_period = $3 \
         GROUP BY av.code ORDER BY av.code",
    )
    .bind(org_id)
    .bind(book.as_str())
    .bind(period)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let accounts: Vec<Value> = rows
        .iter()
        .map(|r| {
            Ok(json!({
                "accountCode": r.try_get::<String, _>("code").map_err(db_err)?,
                "debit": WireMoney::new(r.try_get("dr").map_err(db_err)?, cur),
                "credit": WireMoney::new(r.try_get("cr").map_err(db_err)?, cur),
                "regularDebit": WireMoney::new(r.try_get("reg_dr").map_err(db_err)?, cur),
                "regularCredit": WireMoney::new(r.try_get("reg_cr").map_err(db_err)?, cur),
            }))
        })
        .collect::<Result<_, ProblemDetails>>()?;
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

async fn persist_source_snaps(
    conn: &mut PgConnection,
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
        sqlx::query(
            "INSERT INTO public.fin_month_close_source_snap \
             (id, org_id, close_run_id, source_kind, source_version, read_boundary_jcs, \
              verified_count, is_complete, blocking_count, warning_count, source_digest, \
              evidence_ref, recorded_at_ms) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
        )
        .bind(id.as_str())
        .bind(ctx.org_id.as_str())
        .bind(close_run_id.as_str())
        .bind(source_kind_for(p.provider))
        .bind(&p.boundary.snapshot_version)
        .bind(&boundary_jcs)
        .bind(verified_count)
        .bind(is_complete)
        .bind(blocking_count)
        .bind(warning_count)
        .bind(&src_digest)
        .bind(p.case_ref.as_deref())
        .bind(now_ms)
        .execute(&mut *conn)
        .await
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
        sqlx::query(
            "INSERT INTO public.fin_month_close_source_snap \
             (id, org_id, close_run_id, source_kind, source_version, read_boundary_jcs, \
              verified_count, is_complete, blocking_count, warning_count, source_digest, \
              evidence_ref, recorded_at_ms) \
             VALUES ($1,$2,$3,$4,$5,NULL,1,TRUE,0,0,$6,NULL,$7)",
        )
        .bind(id.as_str())
        .bind(ctx.org_id.as_str())
        .bind(close_run_id.as_str())
        .bind(kind)
        .bind(ver)
        .bind(&src_digest)
        .bind(now_ms)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}

/// Executes a confirmed month-close inside the caller's RLS-scoped PG19 transaction under
/// the period lock, verifying the budget revision on date and atomically persisting the
/// WORM attempt receipt, source snapshots, reversal IDs, OSV snapshot, and late-doc links.
pub async fn execute_confirmed_month_close_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    req: PgConfirmedCloseRequest<'_>,
) -> Result<PgConfirmedCloseResult, CloseAdmissionRejection> {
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

    // Acquire all three serialization barriers in deadlock-free global order:
    // 1) FinBridge org close lock, 2) period advisory lock + fin_period_lock row lock,
    // 3) month-close advisory lock.
    aifina_bridges::finbridge::lock_close(&mut Transaction(conn), org).await?;
    let period_lock_key = format!("{org}:period:{}:{period}", book.as_str());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&period_lock_key)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    let _ = sqlx::query(
        "SELECT lock_status, lock_epoch FROM public.fin_period_lock \
         WHERE org_id = $1 AND book_code = $2 AND period_id = $3 FOR SHARE",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(&period)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    let lock_key = format!("mc:{org}:{}:{period}", book.as_str());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;

    // Idempotent replay by intent_key runs BEFORE budget/as-of verification so a post-commit
    // retry after month rollover (e.g. January retry of December C1) returns ReplayedStored.
    let existing_by_key =
        load_receipt_v2_by_intent_key_raw(conn, ctx, &req.confirmation.intent_key).await?;
    if let Some(existing) = existing_by_key.as_ref() {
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
        let mut replayed = existing.clone();
        replayed.replayed_without_new_run = true;
        return Ok(PgConfirmedCloseResult {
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
        Some(binding) => {
            Some(verify_budget_revision_as_of_date(conn, ctx, &req.confirmation, binding).await?)
        }
        None => None,
    };

    let active_receipt = load_active_v2_receipt(conn, ctx, book, &period).await?;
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
        existing_by_key: existing_by_key.as_ref(),
        active_receipt: active_receipt.as_ref(),
        confirmed_import_boundary: req.confirmed_import_boundary,
        readiness_input: req.readiness_input,
    };

    let outcome = {
        let mut repo = PgSettlementRepository::new(
            conn,
            ctx,
            req.now_ms,
            body_digest_raw.clone(),
            &intent_key,
        )
        .with_license_admission_epoch(req.license_admission_epoch);
        MonthCloseDagOrchestrator::new(&mut repo)
            .execute_confirmed(confirmed_input, req.now_ms)
            .await?
    };

    let CloseAdmissionOutcome::Executed {
        ref receipt,
        ref readiness,
    } = outcome
    else {
        return Ok(PgConfirmedCloseResult {
            outcome,
            attempt_receipt_id: None,
            reversed_entry_ids: Vec::new(),
            osv_snapshot_jcs: None,
            linked_late_posting_ids: Vec::new(),
            verified_budget,
        });
    };
    if receipt.outcome == CloseRunOutcomeKind::NoopAlreadyCurrent {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.unexpected_noop_outcome",
            "confirmed execution must not persist a fingerprint-only noop receipt",
        )
        .with_status(500)
        .into());
    }

    let (attempt_receipt_id, reversed_entry_ids, osv_snapshot_jcs, linked_late_posting_ids) =
        persist_confirmed_outcome(
            conn,
            ctx,
            receipt,
            readiness,
            book,
            &period,
            is_year_reformation,
            currency,
            &budget_ref,
            verified_budget.as_ref(),
            warning_acks_jcs.as_deref(),
            req.current_policy_version,
            req.expected_period_epoch,
            req.permission_epoch,
            req.now_ms,
        )
        .await?;

    Ok(PgConfirmedCloseResult {
        outcome,
        attempt_receipt_id: Some(attempt_receipt_id),
        reversed_entry_ids,
        osv_snapshot_jcs: Some(osv_snapshot_jcs),
        linked_late_posting_ids,
        verified_budget,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "persists atomic WORM receipt, OSV snapshot, reversal IDs, late links, and source snaps inside caller TX"
)]
async fn persist_confirmed_outcome(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    receipt: &CloseReceiptV2,
    readiness: &AggregatedMonthCloseReadiness,
    book: BookScope,
    period: &str,
    is_year_reformation: bool,
    currency: CurrencyCode,
    budget_ref: &aifina_ledger::domain::month_close::consent::BudgetSliceRef,
    verified_budget: Option<&VerifiedBudgetRevision>,
    warning_acks_jcs: Option<&str>,
    current_policy_version: &str,
    expected_period_epoch: i64,
    permission_epoch: i64,
    now_ms: i64,
) -> Result<(PrefixedUlid, Vec<String>, String, Vec<String>), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let reversed_entry_ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM public.fin_journal_entry \
         WHERE org_id = $1 AND close_run_id = $2 AND reversal_of_id IS NOT NULL \
         ORDER BY id",
    )
    .bind(org)
    .bind(receipt.close_run_id.as_str())
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let late_rows = sqlx::query(
        "SELECT id, decision_id, document_id, external_part_key, entry_id, posting_group_id, net_amount_minor \
         FROM public.fin_late_doc_posting_link \
         WHERE org_id = $1 AND book_code = $2 AND target_period = $3 \
         ORDER BY posted_at_ms ASC, id ASC",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(period)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let mut linked_late_posting_ids = Vec::with_capacity(late_rows.len());
    let mut late_links_json = Vec::with_capacity(late_rows.len());
    for r in &late_rows {
        let link_id: String = r.try_get("id").map_err(db_err)?;
        linked_late_posting_ids.push(link_id.clone());
        late_links_json.push(json!({
            "linkId": link_id,
            "decisionId": r.try_get::<String, _>("decision_id").map_err(db_err)?,
            "documentId": r.try_get::<String, _>("document_id").map_err(db_err)?,
            "externalPartKey": r.try_get::<String, _>("external_part_key").map_err(db_err)?,
            "entryId": r.try_get::<String, _>("entry_id").map_err(db_err)?,
            "postingGroupId": r.try_get::<String, _>("posting_group_id").map_err(db_err)?,
            "netAmount": WireMoney::new(r.try_get("net_amount_minor").map_err(db_err)?, currency),
        }));
    }

    let osv_snapshot_jcs = compute_osv_snapshot_jcs(conn, org, book, period, currency).await?;
    let emitted_ids: Vec<&str> = receipt
        .emitted_entry_ids
        .iter()
        .map(aifina_core::JournalEntryId::as_str)
        .collect();
    let emitted_entry_ids_jcs = canonicalize_jcs_string(&emitted_ids).map_err(db_err)?;
    let reversed_entry_ids_jcs = canonicalize_jcs_string(&reversed_entry_ids).map_err(db_err)?;
    let source_versions_jcs = canonicalize_jcs_string(&json!({
        "policyVersion": current_policy_version,
        "budgetVersion": budget_ref.budget_version,
        "budgetRevisionId": verified_budget.map(|b| &b.revision_id),
        "budgetRevisionNo": verified_budget.map(|b| b.revision_no),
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
        posting_period: period,
        is_year_reformation,
        intent_key: &receipt.intent_key,
        body_digest: &body_digest,
        composite_input_digest: &composite_digest,
        financial_fingerprint: &receipt.financial_fingerprint,
        actor_id: ctx.actor_id.as_str(),
        permission_epoch: permission_epoch.max(1),
        policy_version: current_policy_version,
        period_lock_epoch: expected_period_epoch.max(1),
        superseded_run_id: receipt.superseded_run_id.as_ref(),
        budget_version: &budget_ref.budget_version,
        currency_code: currency.as_str(),
        budget_plan_minor: budget_ref.plan_amount.minor,
        budget_actual_minor: budget_ref.actual_amount.minor,
        readiness_snapshot_digest: &readiness_digest,
        warning_acks_jcs,
        source_versions_jcs: &source_versions_jcs,
        emitted_entry_ids_jcs: &emitted_entry_ids_jcs,
        reversed_entry_ids_jcs: &reversed_entry_ids_jcs,
        osv_snapshot_jcs: &osv_snapshot_jcs,
        outcome_kind,
        receipt_jcs: &receipt_jcs,
        recorded_at_ms: now_ms,
    };
    record_confirmed_attempt_receipt(conn, ctx, &receipt_input).await?;
    persist_source_snaps(
        conn,
        ctx,
        &receipt.close_run_id,
        &readiness.readiness.providers,
        &budget_ref.budget_version,
        current_policy_version,
        now_ms,
    )
    .await?;

    Ok((
        attempt_receipt_id,
        reversed_entry_ids,
        osv_snapshot_jcs,
        linked_late_posting_ids,
    ))
}

/// `Send`-safe entry point used by `month_close::dispatch` (`PgCommandBus` TX2) for v2 confirmed
/// month-close payloads. Builds `ReadinessAggregationInput` synchronously (never held across
/// `.await`) while enforcing the exact same lock order, replay, and WORM persistence invariants.
#[expect(
    clippy::too_many_arguments,
    reason = "TX2 v2 dispatch carries connection, tenant context, confirmation, policy/snapshot versions, permissions, epoch, and timestamp"
)]
pub(crate) async fn execute_confirmed_v2_dispatch_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    confirmation: CloseConfirmationV2,
    current_policy_version: &str,
    snapshot_version: &str,
    permissions: ReadinessPermissions,
    expected_period_epoch: i64,
    license_admission_epoch: Option<i64>,
    permission_epoch: i64,
    now_ms: i64,
) -> Result<PgConfirmedCloseResult, ProblemDetails> {
    reject_incompatible_write_version(&confirmation.schema_version)?;
    let org = ctx.org_id.as_str();
    if confirmation.org_id != org || confirmation.actor_id != ctx.actor_id.as_str() {
        return Err(aifina_core::problem_from_code(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_ACTOR_OR_ORG_MISMATCH",
        )
        .with_status(403));
    }
    if !permissions.can_run_close {
        return Err(aifina_core::problem_from_code(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_RUN_PERMISSION_REQUIRED",
        )
        .with_status(403));
    }
    let book = confirmation.book_code;
    let period = confirmation.posting_period.clone();
    if !matches!(book, BookScope::Rsbu | BookScope::Mgmt) {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.invalid_book_scope",
            "RSBU/MGMT only",
        )
        .with_status(422));
    }
    if confirmation.is_year_reformation && !period.ends_with("-12") {
        return Err(aifina_core::problem_from_code(
            "aifina.ledger.year_reformation_requires_december",
            "Dec only",
        )
        .with_status(422));
    }
    if confirmation.intent_key.trim().is_empty() {
        return Err(aifina_core::problem_from_code(
            "aifina.validation.invalid_payload",
            "intentKey must be non-empty",
        )
        .with_status(422));
    }
    let end = period_end_date(&period)?;
    let as_of_date = end.to_string();
    let budget_variance = confirmation
        .budget
        .variance_amount(confirmation.functional_currency)?;
    let body_digest_raw = confirmation.body_digest()?;

    aifina_bridges::finbridge::lock_close(&mut Transaction(conn), org).await?;
    let period_lock_key = format!("{org}:period:{}:{period}", book.as_str());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&period_lock_key)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    let _ = sqlx::query(
        "SELECT lock_status, lock_epoch FROM public.fin_period_lock \
         WHERE org_id = $1 AND book_code = $2 AND period_id = $3 FOR SHARE",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(&period)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    let lock_key = format!("mc:{org}:{}:{period}", book.as_str());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;

    if let Some(existing) =
        load_receipt_v2_by_intent_key_raw(conn, ctx, &confirmation.intent_key).await?
    {
        if existing.org_id != org {
            return Err(aifina_core::problem_from_code(
                "aifina.auth.permission_denied",
                "ERR_CLOSE_RECEIPT_ORG_MISMATCH",
            )
            .with_status(403));
        }
        if !existing.origin_confirmed {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.legacy_origin_unknown",
                "historical v1 run lacks verified metadata; read-only receipt remains available",
            )
            .with_status(409));
        }
        if existing.body_digest != body_digest_raw {
            return Err(aifina_core::problem_from_code(
                "aifina.idempotency.payload_mismatch",
                "reused intentKey carries a different confirmation payload",
            )
            .with_status(409));
        }
        let mut replayed = existing;
        replayed.replayed_without_new_run = true;
        return Ok(PgConfirmedCloseResult {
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

    let active_receipt = load_active_v2_receipt(conn, ctx, book, &period).await?;
    let warning_acks_jcs = (!confirmation.warning_acknowledgements.is_empty())
        .then(|| canonicalize_jcs_string(&confirmation.warning_acknowledgements))
        .transpose()
        .map_err(db_err)?;

    let (outcome, cur) = {
        let mut repo = PgSettlementRepository::new(
            conn,
            ctx,
            now_ms,
            body_digest_raw.clone(),
            &confirmation.intent_key,
        )
        .with_license_admission_epoch(license_admission_epoch);
        let prior = repo.lock_and_load_active_close_run(book, &period).await?;
        let (lock_state, current_epoch) = repo.read_book_period_state(book, &period).await?;
        let _ = PeriodLockStateMachine::verify_close_admission(
            lock_state,
            current_epoch,
            expected_period_epoch,
        )?;
        let pol = repo.resolve_month_close_policy(book, end).await?;
        let b = repo.load_month_close_bundle(book, &period, end).await?;
        if b.license_admission_epoch.is_none_or(|v| v <= 0) {
            return Err(aifina_core::problem_from_code(
                "aifina.license.admission_required",
                "Month close requires a captured license admission epoch",
            )
            .with_status(403));
        }
        if let Some(debt) = b.live_precheck.subledger_debt {
            return Err(debt.refusal());
        }
        let cur = b.functional_currency;
        if confirmation.functional_currency != cur {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.currency_mismatch",
                format!(
                    "org functional currency is `{cur}`, caller supplied `{}`",
                    confirmation.functional_currency
                ),
            )
            .with_status(422));
        }
        let sub_d = jcs_sha256_hex(&b.stage_data).map_err(db_err)?;
        let live_fp = MonthCloseFingerprintInput {
            book_code: book,
            posting_period: period.clone(),
            is_year_reformation: confirmation.is_year_reformation,
            regular_watermark_seq: b.regular_watermark_seq,
            regular_entry_count: b.regular_entry_count,
            quarter_vat_turnover: b.quarter_vat_turnover.clone(),
            pack_sha256: pol.pack_sha256.clone(),
            rule_snapshot_hash: pol.rule_snapshot_hash.clone(),
            coa_profile_sha256: b.coa_profile_sha256.clone(),
            fx_rates_digest: b.fx_rates_digest.clone(),
            payroll_register_digest: b.payroll.register_version_digest.clone(),
            subledger_inputs_digest: sub_d,
        }
        .compute_sha256()?;
        let sd = b.stage_data.into_minor_units(cur)?;
        let live_precheck = PrecheckAuditEngine::from_sources(
            &period,
            end,
            pol.transit_max_business_days,
            &sd.precheck,
            b.live_precheck,
            &sd.assets,
        );
        // Synchronous readiness aggregation: ReadinessAggregationInput is dropped before any .await.
        let live_readiness = aggregate_month_close_readiness(ReadinessAggregationInput {
            org_id: org,
            book_code: book,
            posting_period: &period,
            policy_version: current_policy_version,
            snapshot_version,
            as_of_date: &as_of_date,
            ledger_precheck: live_precheck,
            include_copilot_translation: false,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts {
                required_external_providers: &[],
                max_pages: 4,
                evaluated_at_ms: now_ms,
                max_receipt_age_secs: 3600,
                ..Default::default()
            },
            acknowledgements: confirmation.warning_acknowledgements.clone(),
            extra_exceptions: Vec::new(),
            permissions,
        })?;
        if live_fp != confirmation.financial_fingerprint {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.financial_fingerprint_drifted",
                "financial inputs changed since confirmation; refresh readiness and reconfirm",
            )
            .with_status(409));
        }
        let active_predecessor = prior.as_ref().map(|r| &r.id);
        let decision = validate_close_confirmation(
            &confirmation,
            &live_readiness.readiness,
            org,
            ctx.actor_id.as_str(),
            current_policy_version,
            permissions,
            active_predecessor,
            None,
            active_receipt.as_ref(),
        )?;
        let out = match decision {
            CloseAdmissionDecision::ReplayStoredReceipt { receipt } => {
                CloseAdmissionOutcome::ReplayedStored { receipt }
            }
            CloseAdmissionDecision::NoopExistingCurrent { receipt } => {
                if prior
                    .as_ref()
                    .is_none_or(|p| p.input_fingerprint != live_fp)
                {
                    return Err(aifina_core::problem_from_code(
                        "aifina.ledger.predecessor_mismatch",
                        "active run fingerprint does not match confirmed receipt; refresh and reconfirm",
                    )
                    .with_status(409));
                }
                CloseAdmissionOutcome::NoopCurrent {
                    receipt,
                    readiness: Box::new(live_readiness),
                }
            }
            CloseAdmissionDecision::ExecuteNew {
                predecessor_run_id: _,
                composite_input_digest,
            } => {
                let run_cmd = RunMonthCloseCommand {
                    book_code: book,
                    posting_period: period.clone(),
                    functional_currency: Some(cur),
                    is_year_reformation: confirmation.is_year_reformation,
                    audit_reason: confirmation.audit_reason.clone(),
                };
                let dag_receipt = MonthCloseDagOrchestrator::new(&mut repo)
                    .execute(run_cmd, now_ms)
                    .await?;
                if dag_receipt.outcome == CloseRunOutcomeKind::NoopAlreadyCurrent {
                    return Err(aifina_core::problem_from_code(
                        "aifina.ledger.unexpected_noop_outcome",
                        "confirmed execution must not wrap a fingerprint-only noop receipt as Executed",
                    )
                    .with_status(500));
                }
                let receipt_v2 = CloseReceiptV2 {
                    schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
                    origin_confirmed: true,
                    receipt_id: format!("rcp-{}", dag_receipt.close_run_id),
                    intent_key: confirmation.intent_key.clone(),
                    org_id: confirmation.org_id.clone(),
                    body_digest: body_digest_raw,
                    composite_input_digest,
                    financial_fingerprint: dag_receipt.input_fingerprint,
                    close_run_id: dag_receipt.close_run_id,
                    superseded_run_id: dag_receipt.superseded_run_id,
                    status: CloseRunStatus::Succeeded,
                    outcome: dag_receipt.outcome,
                    policy_version: current_policy_version.to_owned(),
                    budget: Some(confirmation.budget.clone()),
                    budget_variance: Some(budget_variance),
                    readiness_snapshot_digest: Some(
                        live_readiness.readiness.snapshot_digest.clone(),
                    ),
                    reversed_entry_count: dag_receipt.reversed_entry_count,
                    emitted_entry_ids: dag_receipt.emitted_entry_ids,
                    replayed_without_new_run: false,
                    refresh_required: false,
                    warnings: Vec::new(),
                };
                CloseAdmissionOutcome::Executed {
                    receipt: Box::new(receipt_v2),
                    readiness: Box::new(live_readiness),
                }
            }
        };
        (out, cur)
    };

    let CloseAdmissionOutcome::Executed {
        ref receipt,
        ref readiness,
    } = outcome
    else {
        return Ok(PgConfirmedCloseResult {
            outcome,
            attempt_receipt_id: None,
            reversed_entry_ids: Vec::new(),
            osv_snapshot_jcs: None,
            linked_late_posting_ids: Vec::new(),
            verified_budget: None,
        });
    };

    let (attempt_receipt_id, reversed_entry_ids, osv_snapshot_jcs, linked_late_posting_ids) =
        persist_confirmed_outcome(
            conn,
            ctx,
            receipt,
            readiness,
            book,
            &period,
            confirmation.is_year_reformation,
            cur,
            &confirmation.budget,
            None,
            warning_acks_jcs.as_deref(),
            current_policy_version,
            expected_period_epoch,
            permission_epoch,
            now_ms,
        )
        .await?;

    Ok(PgConfirmedCloseResult {
        outcome,
        attempt_receipt_id: Some(attempt_receipt_id),
        reversed_entry_ids,
        osv_snapshot_jcs: Some(osv_snapshot_jcs),
        linked_late_posting_ids,
        verified_budget: None,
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

/// Idempotently records a `D1` decision (`(decision_id, replayed)`). Rejects payload drift on same key.
pub async fn record_late_doc_date_decision(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    input: &LateDocDateDecisionInput<'_>,
) -> Result<(PrefixedUlid, bool), ProblemDetails> {
    let body_digest = ensure_sha256_prefix(input.body_digest);
    let decision_digest = ensure_sha256_prefix(input.decision_digest);
    if let Some(existing) = sqlx::query(
        "SELECT id, body_digest FROM public.fin_late_doc_date_decision \
         WHERE org_id = $1 AND intent_key = $2",
    )
    .bind(ctx.org_id.as_str())
    .bind(input.intent_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?
    {
        let stored_digest: String = existing.try_get("body_digest").map_err(db_err)?;
        if stored_digest != body_digest {
            return Err(aifina_core::problem_from_code(
                "aifina.idempotency.payload_mismatch",
                "reused D1 intent_key carries a different payload",
            )
            .with_status(409));
        }
        let id = PrefixedUlid::parse(&existing.try_get::<String, _>("id").map_err(db_err)?)
            .map_err(db_err)?;
        return Ok((id, true));
    }
    sqlx::query(
        "INSERT INTO public.fin_late_doc_date_decision \
         (id, org_id, book_code, document_id, external_part_key, economic_date, received_on, \
          selected_date, target_period, schema_version, intent_key, body_digest, actor_id, \
          policy_version, reason, expected_period_epoch, expected_document_version, currency_code, \
          amount_minor, resolution, reopen_approval_id, decision_digest, decided_at_ms) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,2,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22)",
    )
    .bind(input.id.as_str())
    .bind(ctx.org_id.as_str())
    .bind(input.book_code)
    .bind(input.document_id.as_str())
    .bind(input.external_part_key)
    .bind(input.economic_date)
    .bind(input.received_on)
    .bind(input.selected_date)
    .bind(input.target_period)
    .bind(input.intent_key)
    .bind(&body_digest)
    .bind(ctx.actor_id.as_str())
    .bind(input.policy_version)
    .bind(input.reason)
    .bind(input.expected_period_epoch)
    .bind(input.expected_document_version)
    .bind(input.currency_code)
    .bind(input.amount_minor)
    .bind(input.resolution)
    .bind(input.reopen_approval_id.map(PrefixedUlid::as_str))
    .bind(&decision_digest)
    .bind(input.decided_at_ms)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok((input.id.clone(), false))
}
