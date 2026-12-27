//! Scoped attempt history query and cursor-paginated unprocessed-items report.
//!
//! Reads durable state before and after acceptance strictly within the caller's
//! organization and scope without mutating attempts, movements, or receipts.
//! Cursors are bound to `(org_id, actor_id, role_id, policy_epoch, intent_key,
//! version, filter)` so cross-scope, cross-role, or stale-version continuations
//! fail closed with `409` and instruct the caller to reset to the allowed filter.
use super::accept::{AcceptanceReceipt, accept_key, load_receipt_raw};
use super::intent::{is_review_intent, parse_review_intent, parse_staged_reply};
use super::rows;
use crate::engines::bank::storage::{encode, invalid, optional_row};
use aifina_core::{PaymentId, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::RawBankStatementEntry;
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::{
    statement_import::{
        AccountAttemptResult, AttemptLineSummary, ClientChannel, CoverageStatus, EntryDisposition,
        INTERACTIVE_IMPORT_VERSION, ImportContractPolicy,
    },
    statement_valuation::UnprocessedEntry,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const DEFAULT_PAGE_LIMIT: usize = 50;
const MAX_PAGE_LIMIT: usize = 200;

fn default_contract_version() -> String {
    INTERACTIVE_IMPORT_VERSION.to_owned()
}

/// Exact per-currency reconciliation across every source line of an attempt.
///
/// All monetary values are decimal strings of integer minor units (`i128` accumulation
/// internally to prevent overflow). Rejected lines with negative amounts are counted
/// separately in `invalid_amount_rejected_count` rather than corrupting totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceCurrencyTotals {
    pub(crate) currency: String,
    pub(crate) new_inflow_minor: String,
    pub(crate) new_outflow_minor: String,
    pub(crate) duplicate_inflow_minor: String,
    pub(crate) duplicate_outflow_minor: String,
    pub(crate) pending_inflow_minor: String,
    pub(crate) pending_outflow_minor: String,
    pub(crate) rejected_inflow_minor: String,
    pub(crate) rejected_outflow_minor: String,
    pub(crate) unselected_new_inflow_minor: String,
    pub(crate) unselected_new_outflow_minor: String,
    pub(crate) total_inflow_minor: String,
    pub(crate) total_outflow_minor: String,
    pub(crate) total_source_count: usize,
    pub(crate) invalid_amount_rejected_count: usize,
}

#[derive(Default)]
struct CurrencyAccumulator {
    new_inflow: i128,
    new_outflow: i128,
    duplicate_inflow: i128,
    duplicate_outflow: i128,
    pending_inflow: i128,
    pending_outflow: i128,
    rejected_inflow: i128,
    rejected_outflow: i128,
    unselected_new_inflow: i128,
    unselected_new_outflow: i128,
    total_source_count: usize,
    invalid_amount_rejected_count: usize,
}

impl CurrencyAccumulator {
    fn add(&mut self, entry: &RawBankStatementEntry, summary: &AttemptLineSummary) {
        self.total_source_count += 1;
        if entry.amount.minor < 0 {
            if summary.disposition == EntryDisposition::Rejected {
                self.invalid_amount_rejected_count += 1;
            }
            return;
        }
        let amt = i128::from(entry.amount.minor);
        let slot = match (summary.disposition, summary.selected, entry.is_credit) {
            (EntryDisposition::New, true, true) => &mut self.new_inflow,
            (EntryDisposition::New, true, false) => &mut self.new_outflow,
            (EntryDisposition::New, false, true) => &mut self.unselected_new_inflow,
            (EntryDisposition::New, false, false) => &mut self.unselected_new_outflow,
            (EntryDisposition::Duplicate, _, true) => &mut self.duplicate_inflow,
            (EntryDisposition::Duplicate, _, false) => &mut self.duplicate_outflow,
            (EntryDisposition::PendingReview, _, true) => &mut self.pending_inflow,
            (EntryDisposition::PendingReview, _, false) => &mut self.pending_outflow,
            (EntryDisposition::Rejected, _, true) => &mut self.rejected_inflow,
            (EntryDisposition::Rejected, _, false) => &mut self.rejected_outflow,
        };
        *slot += amt;
    }

    fn finish(self, currency: String) -> SourceCurrencyTotals {
        let total_inflow = self.new_inflow
            + self.duplicate_inflow
            + self.pending_inflow
            + self.rejected_inflow
            + self.unselected_new_inflow;
        let total_outflow = self.new_outflow
            + self.duplicate_outflow
            + self.pending_outflow
            + self.rejected_outflow
            + self.unselected_new_outflow;
        SourceCurrencyTotals {
            currency,
            new_inflow_minor: self.new_inflow.to_string(),
            new_outflow_minor: self.new_outflow.to_string(),
            duplicate_inflow_minor: self.duplicate_inflow.to_string(),
            duplicate_outflow_minor: self.duplicate_outflow.to_string(),
            pending_inflow_minor: self.pending_inflow.to_string(),
            pending_outflow_minor: self.pending_outflow.to_string(),
            rejected_inflow_minor: self.rejected_inflow.to_string(),
            rejected_outflow_minor: self.rejected_outflow.to_string(),
            unselected_new_inflow_minor: self.unselected_new_inflow.to_string(),
            unselected_new_outflow_minor: self.unselected_new_outflow.to_string(),
            total_inflow_minor: total_inflow.to_string(),
            total_outflow_minor: total_outflow.to_string(),
            total_source_count: self.total_source_count,
            invalid_amount_rejected_count: self.invalid_amount_rejected_count,
        }
    }
}

/// Compute exact per-currency totals across all source lines (including pending/rejected).
pub(crate) fn compute_source_totals(
    entries: &[RawBankStatementEntry],
    summaries: &[AttemptLineSummary],
) -> BTreeMap<String, SourceCurrencyTotals> {
    let mut acc: BTreeMap<String, CurrencyAccumulator> = BTreeMap::new();
    for (entry, summary) in entries.iter().zip(summaries.iter()) {
        acc.entry(entry.amount.currency.as_str().to_owned())
            .or_default()
            .add(entry, summary);
    }
    acc.into_iter()
        .map(|(ccy, a)| (ccy.clone(), a.finish(ccy)))
        .collect()
}

/// Filter options applied to the unprocessed-items report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UnprocessedFilter {
    #[serde(default)]
    pub(crate) disposition: Option<EntryDisposition>,
    #[serde(default)]
    pub(crate) reason_contains: Option<String>,
}

/// Request for `bank.statements.attempt`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReadAttemptRequest {
    #[serde(default)]
    pub(crate) intent_key: Option<String>,
    #[serde(default)]
    pub(crate) attempt_id: Option<PaymentId>,
    #[serde(default)]
    pub(crate) expected_version: Option<u64>,
    #[serde(default)]
    pub(crate) filter: UnprocessedFilter,
    #[serde(default)]
    pub(crate) cursor: Option<String>,
    #[serde(default)]
    pub(crate) limit: Option<usize>,
    #[serde(default = "default_contract_version")]
    pub(crate) contract_version: String,
}

/// Request for `bank.statements.attempt.unprocessed`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UnprocessedReportRequest {
    #[serde(default)]
    pub(crate) intent_key: Option<String>,
    #[serde(default)]
    pub(crate) attempt_id: Option<PaymentId>,
    #[serde(default)]
    pub(crate) expected_version: Option<u64>,
    #[serde(default)]
    pub(crate) disposition: Option<EntryDisposition>,
    #[serde(default)]
    pub(crate) reason_contains: Option<String>,
    #[serde(default)]
    pub(crate) cursor: Option<String>,
    #[serde(default)]
    pub(crate) limit: Option<usize>,
    #[serde(default = "default_contract_version")]
    pub(crate) contract_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorToken {
    binding: String,
    offset: usize,
}

/// Paginated slice of unprocessed entries pinned to one confirmed version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UnprocessedPage {
    pub(crate) items: Vec<UnprocessedEntry>,
    pub(crate) total_matching: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) next_cursor: Option<String>,
    pub(crate) has_more: bool,
    pub(crate) version: u64,
    pub(crate) last_confirmed_version: u64,
    pub(crate) applied_filter: UnprocessedFilter,
}

/// Counts across mutually exclusive disposition groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DispositionCounts {
    pub(crate) added: usize,
    pub(crate) duplicate: usize,
    pub(crate) pending_review: usize,
    pub(crate) rejected: usize,
    pub(crate) unselected_new: usize,
    pub(crate) total_source_lines: usize,
}

/// Movement summary returned for accepted attempts (canonical money strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttemptMovementView {
    pub(crate) id: PrefixedUlid,
    pub(crate) account_id: PrefixedUlid,
    pub(crate) relation: String,
    pub(crate) booking_date: String,
    pub(crate) amount_minor: String,
    pub(crate) currency: String,
    pub(crate) is_credit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) journal_entry_id: Option<String>,
}

/// Unified response for `bank.statements.attempt` covering before- and after-apply states.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttemptHistoryView {
    pub(crate) stage: String,
    pub(crate) status: String,
    pub(crate) contract_version: String,
    pub(crate) attempt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) import_id: Option<PaymentId>,
    pub(crate) intent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) account_id: Option<PrefixedUlid>,
    pub(crate) preview_version: u64,
    pub(crate) last_confirmed_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) accepted_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) coverage: Option<CoverageStatus>,
    pub(crate) disputed_days_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) counts: Option<DispositionCounts>,
    pub(crate) totals_by_currency: BTreeMap<String, SourceCurrencyTotals>,
    pub(crate) unknown_accounts: Vec<String>,
    pub(crate) accounts: Vec<AccountAttemptResult>,
    pub(crate) movements: Vec<AttemptMovementView>,
    pub(crate) unprocessed_page: UnprocessedPage,
    pub(crate) read_only_historical: bool,
}

enum LoadedAttempt {
    Accepted(Box<AcceptanceReceipt>),
    Job {
        id: String,
        intent_key: String,
        state: String,
        request_jcs: String,
    },
}

fn require_lookup_key<'a>(
    intent_key: &'a Option<String>,
    attempt_id: &'a Option<PaymentId>,
) -> Result<(), ProblemDetails> {
    let has_intent = intent_key.as_deref().is_some_and(|s| !s.trim().is_empty());
    if !has_intent && attempt_id.is_none() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey or attemptId is required",
        )
        .with_status(400));
    }
    Ok(())
}

fn page_limit(limit: Option<usize>) -> Result<usize, ProblemDetails> {
    let lim = limit.unwrap_or(DEFAULT_PAGE_LIMIT);
    if lim == 0 || lim > MAX_PAGE_LIMIT {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("limit must be between 1 and {MAX_PAGE_LIMIT}"),
        )
        .with_status(422));
    }
    Ok(lim)
}

fn cursor_binding(
    ctx: &TenantCtx,
    intent_key: &str,
    version: u64,
    filter: &UnprocessedFilter,
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&(
        ctx.org_id.as_str(),
        ctx.actor_id.as_str(),
        ctx.active_role_id.as_str(),
        ctx.policy_epoch,
        intent_key,
        version,
        filter,
    ))
    .map_err(invalid)
}

fn decode_cursor(
    raw: Option<&str>,
    expected_binding: &str,
    last_confirmed_version: u64,
) -> Result<usize, ProblemDetails> {
    let Some(token) = raw else {
        return Ok(0);
    };
    let bytes = URL_SAFE_NO_PAD.decode(token).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.bank.cursor_scope_mismatch",
            format!(
                "invalid continuation cursor; resetCursor=true allowedFilter=DEFAULT lastConfirmedVersion={last_confirmed_version}"
            ),
        )
        .with_status(409)
    })?;
    let parsed: CursorToken = serde_json::from_slice(&bytes).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.bank.cursor_scope_mismatch",
            format!(
                "malformed continuation cursor; resetCursor=true allowedFilter=DEFAULT lastConfirmedVersion={last_confirmed_version}"
            ),
        )
        .with_status(409)
    })?;
    if parsed.binding != expected_binding {
        return Err(ProblemDetails::from_code(
            "aifina.bank.cursor_scope_mismatch",
            format!(
                "continuation cursor does not match current org, role, version, or filter; resetCursor=true allowedFilter=DEFAULT lastConfirmedVersion={last_confirmed_version}"
            ),
        )
        .with_status(409));
    }
    Ok(parsed.offset)
}

fn encode_cursor(binding: &str, offset: usize) -> Result<String, ProblemDetails> {
    let token = CursorToken {
        binding: binding.to_owned(),
        offset,
    };
    let raw = encode(&token)?;
    Ok(URL_SAFE_NO_PAD.encode(raw.as_bytes()))
}

fn paginate_unprocessed(
    ctx: &TenantCtx,
    intent_key: &str,
    version: u64,
    all: &[UnprocessedEntry],
    filter: &UnprocessedFilter,
    cursor: Option<&str>,
    limit: usize,
) -> Result<UnprocessedPage, ProblemDetails> {
    let last_confirmed_version = version;
    let reason_needle = filter
        .reason_contains
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let filtered: Vec<UnprocessedEntry> = all
        .iter()
        .filter(|item| {
            filter.disposition.is_none_or(|d| item.disposition == d)
                && reason_needle
                    .as_deref()
                    .is_none_or(|n| item.reason_code.to_ascii_lowercase().contains(n))
        })
        .cloned()
        .collect();
    let binding = cursor_binding(ctx, intent_key, version, filter)?;
    let offset = decode_cursor(cursor, &binding, last_confirmed_version)?;
    let total_matching = filtered.len();
    let end = offset.saturating_add(limit).min(total_matching);
    let items = if offset < total_matching {
        filtered[offset..end].to_vec()
    } else {
        Vec::new()
    };
    let has_more = end < total_matching;
    let next_cursor = if has_more {
        Some(encode_cursor(&binding, end)?)
    } else {
        None
    };
    Ok(UnprocessedPage {
        items,
        total_matching,
        next_cursor,
        has_more,
        version,
        last_confirmed_version,
        applied_filter: filter.clone(),
    })
}

async fn load_attempt(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &Option<String>,
    attempt_id: &Option<PaymentId>,
) -> Result<Option<LoadedAttempt>, ProblemDetails> {
    let org = ctx.org_id.as_str();
    if let Some(key) = intent_key.as_deref().filter(|s| !s.trim().is_empty()) {
        if let Some(row) = optional_row(
            db,
            "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
            vec![org.into(), accept_key(key).into()],
        )
        .await?
        {
            let raw = row.get("request_jcs").ok_or_else(|| invalid("receipt"))?;
            return Ok(Some(LoadedAttempt::Accepted(Box::new(load_receipt_raw(
                raw,
            )?))));
        }
        if let Some(row) = optional_row(
            db,
            "SELECT id,request_key,state,request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2",
            vec![org.into(), key.into()],
        )
        .await?
        {
            return Ok(Some(LoadedAttempt::Job {
                id: row.get("id").cloned().ok_or_else(|| invalid("job id"))?,
                intent_key: row
                    .get("request_key")
                    .cloned()
                    .ok_or_else(|| invalid("request_key"))?,
                state: row.get("state").cloned().ok_or_else(|| invalid("state"))?,
                request_jcs: row
                    .get("request_jcs")
                    .cloned()
                    .unwrap_or_default(),
            }));
        }
        return Ok(None);
    }
    let Some(aid) = attempt_id else {
        return Ok(None);
    };
    let Some(row) = optional_row(
        db,
        "SELECT id,request_key,state,request_jcs FROM bnk_sync_job WHERE org_id=$1 AND id=$2",
        vec![org.into(), aid.as_str().into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let req_key = row
        .get("request_key")
        .cloned()
        .ok_or_else(|| invalid("request_key"))?;
    let raw = row.get("request_jcs").cloned().unwrap_or_default();
    if req_key.starts_with("accept:")
        && let Ok(receipt) = load_receipt_raw(&raw)
    {
        return Ok(Some(LoadedAttempt::Accepted(Box::new(receipt))));
    }
    if !req_key.starts_with("accept:")
        && let Some(accepted) = optional_row(
            db,
            "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
            vec![org.into(), accept_key(&req_key).into()],
        )
        .await?
    {
        let accepted_raw = accepted
            .get("request_jcs")
            .ok_or_else(|| invalid("receipt"))?;
        return Ok(Some(LoadedAttempt::Accepted(Box::new(load_receipt_raw(
            accepted_raw,
        )?))));
    }
    Ok(Some(LoadedAttempt::Job {
        id: row.get("id").cloned().ok_or_else(|| invalid("job id"))?,
        intent_key: req_key,
        state: row.get("state").cloned().ok_or_else(|| invalid("state"))?,
        request_jcs: raw,
    }))
}

fn check_expected_version(expected: Option<u64>, actual: u64) -> Result<(), ProblemDetails> {
    if let Some(exp) = expected
        && exp != actual
    {
        return Err(ProblemDetails::from_code(
            "aifina.bank.version_changed",
            format!("attempt version changed: expected {exp}, lastConfirmedVersion={actual}"),
        )
        .with_status(409));
    }
    Ok(())
}

/// Read an attempt's history, movements, currency totals, and paginated exceptions.
pub(crate) async fn read_attempt(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &ReadAttemptRequest,
    policy: &ImportContractPolicy,
) -> Result<Option<AttemptHistoryView>, ProblemDetails> {
    let negotiated = policy.negotiate(ClientChannel::NativeBridge, &req.contract_version, false)?;
    require_lookup_key(&req.intent_key, &req.attempt_id)?;
    let limit = page_limit(req.limit)?;
    let Some(loaded) = load_attempt(db, ctx, &req.intent_key, &req.attempt_id).await? else {
        return Ok(None);
    };
    match loaded {
        LoadedAttempt::Accepted(receipt) => {
            check_expected_version(req.expected_version, receipt.last_confirmed_version)?;
            let mut id_roles = BTreeMap::<String, &'static str>::new();
            let mut wanted = BTreeSet::new();
            for id in &receipt.added_ids {
                id_roles.insert(id.as_str().to_owned(), "ADDED");
                wanted.insert(id.as_str().to_owned());
            }
            for id in &receipt.duplicate_ids {
                id_roles
                    .entry(id.as_str().to_owned())
                    .or_insert("DUPLICATE");
                wanted.insert(id.as_str().to_owned());
            }
            let movements = if wanted.is_empty() {
                Vec::new()
            } else {
                let loaded_rows = rows::load(
                    db,
                    ctx,
                    "AND account_id=$2",
                    vec![
                        ctx.org_id.as_str().into(),
                        receipt.account_id.as_str().into(),
                    ],
                )
                .await?;
                loaded_rows
                    .into_iter()
                    .filter(|r| wanted.contains(r.id.as_str()))
                    .map(|r| AttemptMovementView {
                        relation: id_roles
                            .get(r.id.as_str())
                            .copied()
                            .unwrap_or("ADDED")
                            .to_owned(),
                        id: r.id,
                        account_id: r.scope.account,
                        booking_date: r.entry.booking_date.to_string(),
                        amount_minor: r.entry.amount.minor.to_string(),
                        currency: r.entry.amount.currency.as_str().to_owned(),
                        is_credit: r.entry.is_credit,
                        journal_entry_id: r.journal_entry_id.map(|j| j.as_str().to_owned()),
                    })
                    .collect()
            };
            let counts = DispositionCounts {
                added: receipt.report.added_count,
                duplicate: receipt.report.duplicate_count,
                pending_review: receipt.report.pending_review_count,
                rejected: receipt.report.rejected_count,
                unselected_new: receipt.report.unselected_new_count,
                total_source_lines: receipt.report.added_count
                    + receipt.report.duplicate_count
                    + receipt.report.pending_review_count
                    + receipt.report.rejected_count
                    + receipt.report.unselected_new_count,
            };
            let unprocessed_page = paginate_unprocessed(
                ctx,
                &receipt.intent_key,
                receipt.last_confirmed_version,
                &receipt.report.unprocessed,
                &req.filter,
                req.cursor.as_deref(),
                limit,
            )?;
            Ok(Some(AttemptHistoryView {
                stage: "AFTER_APPLY".to_owned(),
                status: "ACCEPTED".to_owned(),
                contract_version: receipt.contract_version,
                attempt_id: receipt.receipt_id.as_str().to_owned(),
                import_id: receipt.import_id,
                intent_key: receipt.intent_key,
                account_id: Some(receipt.account_id),
                preview_version: receipt.preview_version,
                last_confirmed_version: receipt.last_confirmed_version,
                source_sha256: Some(receipt.source_sha256),
                accepted_at_ms: Some(receipt.accepted_at_ms),
                coverage: Some(receipt.report.coverage),
                disputed_days_open: receipt.report.disputed_days_open,
                counts: Some(counts),
                totals_by_currency: receipt.totals_by_currency,
                unknown_accounts: receipt.unknown_accounts,
                accounts: Vec::new(),
                movements,
                unprocessed_page,
                read_only_historical: negotiated.read_only_historical,
            }))
        }
        LoadedAttempt::Job {
            id,
            intent_key,
            state,
            request_jcs,
        } => {
            if let Some(staged) = parse_staged_reply(&request_jcs) {
                let ver = staged.attempt.preview_version;
                check_expected_version(req.expected_version, ver)?;
                let mut unknown_accounts = Vec::new();
                let mut unprocessed = Vec::new();
                let mut coverage = None;
                for acc in &staged.attempt.accounts {
                    if acc.unknown_account {
                        unknown_accounts.push(acc.account20.clone());
                        continue;
                    }
                    coverage = Some(acc.coverage);
                    for item in &acc.items {
                        if matches!(
                            item.disposition,
                            EntryDisposition::PendingReview | EntryDisposition::Rejected
                        ) {
                            let reason = item
                                .reason_code
                                .clone()
                                .unwrap_or_else(|| "PENDING_REVIEW".to_owned());
                            let action = match item.disposition {
                                EntryDisposition::Rejected => "fix_source_and_reimport",
                                _ if reason.contains("ARTICLE") => "assign_article",
                                _ => "resolve_dispute",
                            };
                            unprocessed.push(UnprocessedEntry {
                                line_index: item.line_index,
                                disposition: item.disposition,
                                reason_code: reason,
                                available_action: action.to_owned(),
                            });
                        }
                    }
                }
                let unprocessed_page = paginate_unprocessed(
                    ctx,
                    &intent_key,
                    ver,
                    &unprocessed,
                    &req.filter,
                    req.cursor.as_deref(),
                    limit,
                )?;
                return Ok(Some(AttemptHistoryView {
                    stage: "BEFORE_APPLY".to_owned(),
                    status: staged.stage_status,
                    contract_version: staged.contract_version,
                    attempt_id: id,
                    import_id: None,
                    intent_key,
                    account_id: None,
                    preview_version: ver,
                    last_confirmed_version: ver,
                    source_sha256: Some(staged.batch_sha256),
                    accepted_at_ms: None,
                    coverage,
                    disputed_days_open: !unprocessed.is_empty(),
                    counts: None,
                    totals_by_currency: BTreeMap::new(),
                    unknown_accounts,
                    accounts: staged.attempt.accounts,
                    movements: Vec::new(),
                    unprocessed_page,
                    read_only_historical: negotiated.read_only_historical,
                }));
            }
            let version = 0;
            check_expected_version(req.expected_version, version)?;
            let contract_version = if is_review_intent(&request_jcs) {
                parse_review_intent(&request_jcs)?.contract_version
            } else {
                req.contract_version.clone()
            };
            let unprocessed_page = paginate_unprocessed(
                ctx,
                &intent_key,
                version,
                &[],
                &req.filter,
                req.cursor.as_deref(),
                limit,
            )?;
            Ok(Some(AttemptHistoryView {
                stage: "BEFORE_APPLY".to_owned(),
                status: state,
                contract_version,
                attempt_id: id,
                import_id: None,
                intent_key,
                account_id: None,
                preview_version: version,
                last_confirmed_version: version,
                source_sha256: None,
                accepted_at_ms: None,
                coverage: None,
                disputed_days_open: false,
                counts: None,
                totals_by_currency: BTreeMap::new(),
                unknown_accounts: Vec::new(),
                accounts: Vec::new(),
                movements: Vec::new(),
                unprocessed_page,
                read_only_historical: negotiated.read_only_historical,
            }))
        }
    }
}

/// Dispatch `bank.statements.attempt` from the shared bank storage router.
pub(crate) async fn read_attempt_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: ReadAttemptRequest = serde_json::from_str(raw).map_err(invalid)?;
    let view = read_attempt(db, ctx, &req, &ImportContractPolicy::v2_enabled()).await?;
    match view {
        Some(v) => encode(&v),
        None => Ok("null".into()),
    }
}

/// Dispatch `bank.statements.attempt.unprocessed` from the shared bank storage router.
pub(crate) async fn unprocessed_report_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: UnprocessedReportRequest = serde_json::from_str(raw).map_err(invalid)?;
    let attempt_req = ReadAttemptRequest {
        intent_key: req.intent_key,
        attempt_id: req.attempt_id,
        expected_version: req.expected_version,
        filter: UnprocessedFilter {
            disposition: req.disposition,
            reason_contains: req.reason_contains,
        },
        cursor: req.cursor,
        limit: req.limit,
        contract_version: req.contract_version,
    };
    let Some(view) =
        read_attempt(db, ctx, &attempt_req, &ImportContractPolicy::v2_enabled()).await?
    else {
        return Ok("null".into());
    };
    encode(&view.unprocessed_page)
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
