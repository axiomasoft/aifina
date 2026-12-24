//! Atomic single-account selection acceptance bound to a durable receipt and preview version.
//!
//! Runs inside the caller's writer-locked [`StatementStore`] transaction so movements,
//! source import linkage, treasury-shield checks, preview version advancement, and the
//! idempotent receipt commit or roll back together.
use super::{StatementStore, rows};
use crate::engines::bank::storage::{encode, invalid, optional_row};
use aifina_core::{DateRange, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::{
    dedup::{IncrementalPositionMode, StatementDedupEngine, StatementScope},
    statement_import::{
        AttemptLineSummary, ClientChannel, CoverageStatus, EntryDisposition,
        INTERACTIVE_IMPORT_VERSION, ImportContractPolicy, NegotiatedVersion,
    },
    statement_valuation::{BatchDispositionReport, summarize_batch},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const ACCEPT_PREFIX: &str = "accept:";
const SRC_STATE_PREFIX: &str = "src_state:";
const RECEIPT_KIND: &str = "STATEMENT_ACCEPT_RECEIPT";
const SRC_STATE_KIND: &str = "STATEMENT_SOURCE_STATE";

fn default_contract_version() -> String {
    INTERACTIVE_IMPORT_VERSION.to_owned()
}

/// Request to atomically accept selected lines from a reviewed single-account batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AcceptSelectionRequest {
    pub(crate) connection_id: PaymentId,
    pub(crate) account_id: PrefixedUlid,
    pub(crate) period: DateRange,
    pub(crate) source_sha256: String,
    pub(crate) intent_key: String,
    pub(crate) expected_preview_version: u64,
    pub(crate) is_partial_source: bool,
    pub(crate) entries: Vec<RawBankStatementEntry>,
    pub(crate) selected_indices: Vec<u32>,
    #[serde(default)]
    pub(crate) line_reasons: BTreeMap<u32, String>,
    #[serde(default)]
    pub(crate) unknown_accounts: Vec<String>,
    pub(crate) requested_coverage: CoverageStatus,
    pub(crate) accepted_at_ms: i64,
    pub(crate) accept_enabled: bool,
    #[serde(default = "default_contract_version")]
    pub(crate) contract_version: String,
}

/// Durable receipt linking an accepted selection, source digest, and line outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AcceptanceReceipt {
    pub(crate) record_kind: String,
    #[serde(default = "default_contract_version")]
    pub(crate) contract_version: String,
    pub(crate) receipt_id: PaymentId,
    pub(crate) import_id: Option<PaymentId>,
    pub(crate) intent_key: String,
    pub(crate) request_sha256: String,
    pub(crate) source_sha256: String,
    pub(crate) account_id: PrefixedUlid,
    pub(crate) preview_version: u64,
    pub(crate) last_confirmed_version: u64,
    pub(crate) accepted_at_ms: i64,
    pub(crate) added_ids: Vec<PrefixedUlid>,
    pub(crate) duplicate_ids: Vec<PrefixedUlid>,
    pub(crate) report: BatchDispositionReport,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) totals_by_currency: BTreeMap<String, super::history::SourceCurrencyTotals>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) unknown_accounts: Vec<String>,
    pub(crate) replayed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceState {
    record_kind: String,
    source_sha256: String,
    account_id: PrefixedUlid,
    preview_version: u64,
    import_id: Option<PaymentId>,
}

pub(super) fn accept_key(intent_key: &str) -> String {
    format!("{ACCEPT_PREFIX}{intent_key}")
}

fn src_state_key(account_id: &PrefixedUlid, source_sha256: &str) -> String {
    format!("{SRC_STATE_PREFIX}{account_id}:{source_sha256}")
}

pub(super) fn load_receipt_raw(raw: &str) -> Result<AcceptanceReceipt, ProblemDetails> {
    let rec: AcceptanceReceipt = serde_json::from_str(raw).map_err(invalid)?;
    if rec.record_kind != RECEIPT_KIND {
        return Err(invalid("unexpected acceptance receipt kind"));
    }
    Ok(rec)
}

/// Read an existing acceptance receipt by `intent_key` (remains available during rollback).
pub(crate) async fn read_acceptance_receipt(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<Option<AcceptanceReceipt>, ProblemDetails> {
    if intent_key.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![ctx.org_id.as_str().into(), accept_key(intent_key).into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row.get("request_jcs").ok_or_else(|| invalid("receipt"))?;
    Ok(Some(load_receipt_raw(raw)?))
}

/// Read an existing acceptance receipt after negotiating client contract compatibility.
pub(crate) async fn read_acceptance_receipt_with_policy(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &str,
    contract_version: &str,
    policy: &ImportContractPolicy,
) -> Result<(NegotiatedVersion, Option<AcceptanceReceipt>), ProblemDetails> {
    let negotiated = policy.negotiate(ClientChannel::NativeBridge, contract_version, false)?;
    let receipt = read_acceptance_receipt(db, ctx, intent_key).await?;
    Ok((negotiated, receipt))
}

async fn load_source_state(
    db: &mut impl TaxStorePort,
    org: &str,
    account_id: &PrefixedUlid,
    source_sha256: &str,
) -> Result<Option<SourceState>, ProblemDetails> {
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![org.into(), src_state_key(account_id, source_sha256).into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row
        .get("request_jcs")
        .ok_or_else(|| invalid("source state"))?;
    let state: SourceState = serde_json::from_str(raw).map_err(invalid)?;
    if state.record_kind != SRC_STATE_KIND {
        return Err(invalid("unexpected source state kind"));
    }
    Ok(Some(state))
}

/// Atomically accept selected statement lines under account lock.
pub(crate) async fn accept_selection(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    req: &AcceptSelectionRequest,
) -> Result<AcceptanceReceipt, ProblemDetails> {
    accept_selection_with_hook(db, ctx, req, |_| Ok(())).await
}

/// Internal variant exposing a per-row write hook for deterministic rollback testing.
pub(crate) async fn accept_selection_with_hook(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    req: &AcceptSelectionRequest,
    mut after_row_write: impl FnMut(usize) -> Result<(), ProblemDetails>,
) -> Result<AcceptanceReceipt, ProblemDetails> {
    let policy = if req.accept_enabled {
        ImportContractPolicy::v2_enabled()
    } else {
        ImportContractPolicy::v2_enabled().rollback_disable_v2_announcement()
    };
    match policy.negotiate(ClientChannel::NativeBridge, &req.contract_version, true) {
        Ok(_) => {}
        Err(err) if err.status == 409 && !req.accept_enabled => {
            return Err(ProblemDetails::from_code(
                "aifina.bank.accept_disabled",
                "statement acceptance disabled; receipt history remains readable",
            )
            .with_status(409));
        }
        Err(err) => return Err(err),
    }
    if req.intent_key.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    if req.source_sha256.len() != 64
        || !req
            .source_sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(invalid("sourceSha256 must be 64 lowercase hex characters"));
    }
    let org = ctx.org_id.as_str();
    let acc_str = req.account_id.as_str();
    let acct_row = optional_row(
        db,
        "SELECT currency_code FROM bnk_account WHERE org_id=$1 AND id=$2 AND connection_id=$3",
        vec![
            org.into(),
            acc_str.into(),
            req.connection_id.as_str().into(),
        ],
    )
    .await?
    .ok_or_else(|| invalid("account outside connection scope"))?;
    let currency: aifina_core::CurrencyCode = acct_row
        .get("currency_code")
        .ok_or_else(|| invalid("currency"))?
        .parse()
        .map_err(invalid)?;

    let mut selected_set = BTreeSet::new();
    for &idx in &req.selected_indices {
        if usize::try_from(idx).unwrap_or(usize::MAX) >= req.entries.len() {
            return Err(invalid("selected index out of bounds"));
        }
        if !selected_set.insert(idx) {
            return Err(invalid("duplicate selected index"));
        }
    }

    let request_sha256 = jcs_sha256_hex(&(
        &req.connection_id,
        &req.account_id,
        &req.source_sha256,
        req.expected_preview_version,
        &selected_set,
        req.period,
        &req.entries,
        &req.line_reasons,
    ))
    .map_err(invalid)?;

    db.lock(org, acc_str).await?;

    if let Some(mut existing) = read_acceptance_receipt(db, ctx, &req.intent_key).await? {
        if existing.request_sha256 != request_sha256 {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "intentKey reused with modified selection or payload",
            )
            .with_status(409));
        }
        existing.replayed = true;
        return Ok(existing);
    }

    let prev_state = load_source_state(db, org, &req.account_id, &req.source_sha256).await?;
    let current_ver = prev_state.as_ref().map_or(1, |s| s.preview_version);
    if req.expected_preview_version != current_ver {
        return Err(ProblemDetails::from_code(
            "aifina.bank.stale_preview",
            format!(
                "preview version stale: expected {}, current {current_ver}",
                req.expected_preview_version
            ),
        )
        .with_status(409));
    }

    let prior = rows::load(
        db,
        ctx,
        "AND account_id=$2",
        vec![org.into(), acc_str.into()],
    )
    .await?;
    let prior_ids: BTreeSet<_> = prior.iter().map(|r| r.id.clone()).collect();
    let prior_by_id: BTreeMap<_, _> = prior.iter().map(|r| (&r.id, r)).collect();
    let scope = StatementScope {
        org: ctx.org_id.clone(),
        account: req.account_id.clone(),
    };

    // Classify every valid line against the FULL source before filtering to selected indices.
    let mut valid_indices = Vec::new();
    let mut valid_entries = Vec::new();
    let mut rejected_set = BTreeSet::new();
    for (idx, e) in req.entries.iter().enumerate() {
        let idx_u32 = u32::try_from(idx).map_err(invalid)?;
        let bad = e.booking_date < req.period.start()
            || e.booking_date > req.period.end()
            || e.amount.currency != currency
            || e.amount.minor < 0
            || req
                .line_reasons
                .get(&idx_u32)
                .is_some_and(|r| r.starts_with("REJECTED:"));
        if bad {
            if selected_set.contains(&idx_u32) {
                return Err(invalid("cannot accept rejected statement line"));
            }
            rejected_set.insert(idx_u32);
        } else {
            valid_indices.push(idx_u32);
            valid_entries.push(e.clone());
        }
    }

    let next_id = || PaymentId::generate().into();
    let outcome = if req.is_partial_source {
        StatementDedupEngine::merge_incremental(
            &scope,
            &prior,
            &valid_entries,
            IncrementalPositionMode::Unconfirmed,
            next_id,
        )
    } else {
        StatementDedupEngine::merge_complete_with_ids(&scope, &prior, &valid_entries, next_id)
    }
    .map_err(invalid)?;

    let mut resolved_by_idx = BTreeMap::<u32, PrefixedUlid>::new();
    for (&idx_u32, id) in valid_indices.iter().zip(outcome.resolved_ids.iter()) {
        resolved_by_idx.insert(idx_u32, id.clone());
    }
    let outcome_by_id: BTreeMap<_, _> = outcome.rows.iter().map(|r| (&r.id, r)).collect();

    let mut line_summaries = Vec::with_capacity(req.entries.len());
    let mut added_ids = Vec::new();
    let mut duplicate_ids = Vec::new();
    let mut to_save = Vec::new();

    for idx in 0..req.entries.len() {
        let idx_u32 = u32::try_from(idx).map_err(invalid)?;
        if rejected_set.contains(&idx_u32) {
            line_summaries.push(AttemptLineSummary {
                line_index: idx_u32,
                disposition: EntryDisposition::Rejected,
                selected: false,
                reason_code: Some(
                    req.line_reasons
                        .get(&idx_u32)
                        .cloned()
                        .unwrap_or_else(|| "REJECTED_INVALID_LINE".to_owned()),
                ),
                statement_tx_id: None,
            });
            continue;
        }
        let tx_id = resolved_by_idx
            .get(&idx_u32)
            .ok_or_else(|| invalid("missing resolved id"))?;
        let is_prior = prior_ids.contains(tx_id);
        let reason = req.line_reasons.get(&idx_u32).cloned();
        let selected = selected_set.contains(&idx_u32);
        if is_prior {
            duplicate_ids.push(tx_id.clone());
            line_summaries.push(AttemptLineSummary {
                line_index: idx_u32,
                disposition: EntryDisposition::Duplicate,
                selected: false,
                reason_code: reason,
                statement_tx_id: Some(tx_id.as_str().parse().map_err(invalid)?),
            });
        } else if reason
            .as_deref()
            .is_some_and(|r| r.contains("AMBIGUOUS") || r.contains("ARTICLE"))
        {
            if selected {
                return Err(invalid("cannot accept unresolved pending line"));
            }
            line_summaries.push(AttemptLineSummary {
                line_index: idx_u32,
                disposition: EntryDisposition::PendingReview,
                selected: false,
                reason_code: reason,
                statement_tx_id: None,
            });
        } else if selected {
            let row = *outcome_by_id
                .get(tx_id)
                .ok_or_else(|| invalid("missing merged row"))?;
            if prior_by_id.get(tx_id) != Some(&row) {
                to_save.push((row, &req.entries[idx], tx_id.clone()));
            }
            added_ids.push(tx_id.clone());
            line_summaries.push(AttemptLineSummary {
                line_index: idx_u32,
                disposition: EntryDisposition::New,
                selected: true,
                reason_code: reason,
                statement_tx_id: Some(tx_id.as_str().parse().map_err(invalid)?),
            });
        } else {
            line_summaries.push(AttemptLineSummary {
                line_index: idx_u32,
                disposition: EntryDisposition::New,
                selected: false,
                reason_code: reason,
                statement_tx_id: None,
            });
        }
    }

    let report = summarize_batch(&line_summaries, req.requested_coverage);
    let totals_by_currency = super::history::compute_source_totals(&req.entries, &line_summaries);

    // Ensure one durable bnk_statement_import record per (account_id, source_sha256).
    let existing_import = prev_state.as_ref().and_then(|s| s.import_id.clone());
    let db_import = optional_row(
        db,
        "SELECT id FROM bnk_statement_import WHERE org_id=$1 AND account_id=$2 AND source_sha256=$3",
        vec![org.into(), acc_str.into(), req.source_sha256.as_str().into()],
    )
    .await?
    .and_then(|r| r.get("id").and_then(|v| v.parse::<PaymentId>().ok()));
    let mut import_id = existing_import.or(db_import);
    if !to_save.is_empty() && import_id.is_none() {
        let new_imp = PaymentId::generate();
        db.execute(
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
             VALUES($1,$2,$3,$4,$5,$6)",
            vec![
                org.into(),
                new_imp.as_str().into(),
                acc_str.into(),
                req.source_sha256.as_str().into(),
                req.period.start().to_string().into(),
                req.period.end().to_string().into(),
            ],
        )
        .await?;
        import_id = Some(new_imp);
    }

    let save_imp = import_id.as_ref();
    for (written, (row, raw_entry, tx_id)) in to_save.into_iter().enumerate() {
        let imp = save_imp.ok_or_else(|| invalid("missing import id"))?;
        db.lock(org, tx_id.as_str()).await?;
        rows::save(db, row, imp).await?;
        if raw_entry.status == BankStatementEntryStatus::PostedSettled && !raw_entry.is_credit {
            crate::engines::bank::treasury_shield::reconcile(
                db,
                ctx,
                acc_str,
                tx_id.as_str(),
                raw_entry,
            )
            .await?;
        }
        after_row_write(written + 1)?;
    }

    let next_ver = current_ver
        .checked_add(1)
        .ok_or_else(|| invalid("preview version overflow"))?;
    let state_rec = SourceState {
        record_kind: SRC_STATE_KIND.to_owned(),
        source_sha256: req.source_sha256.clone(),
        account_id: req.account_id.clone(),
        preview_version: next_ver,
        import_id: import_id.clone(),
    };
    let state_json = encode(&state_rec)?;
    let state_k = src_state_key(&req.account_id, &req.source_sha256);
    if prev_state.is_some() {
        db.execute(
            "UPDATE bnk_sync_job SET request_jcs=$1 WHERE org_id=$2 AND request_key=$3 AND job_kind='STATEMENT'",
            vec![state_json.into(), org.into(), state_k.into()],
        )
        .await?;
    } else {
        db.execute(
            "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
             VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
            vec![
                org.into(),
                PaymentId::generate().as_str().into(),
                req.connection_id.as_str().into(),
                state_k.into(),
                state_json.into(),
            ],
        )
        .await?;
    }

    let receipt_id = PaymentId::generate();
    let src_ref_id = import_id.as_ref().unwrap_or(&receipt_id).as_str();
    for idx in 0..req.entries.len() {
        let idx_u32 = u32::try_from(idx).map_err(invalid)?;
        if let Some(tx_id) = resolved_by_idx.get(&idx_u32) {
            let is_added = added_ids.contains(tx_id);
            let is_dup = duplicate_ids.contains(tx_id);
            if is_added || is_dup {
                super::lineage::append_source(
                    db,
                    ctx,
                    req.connection_id.as_str(),
                    tx_id,
                    super::lineage::MovementSourceRef::from_entry(
                        "FILE",
                        src_ref_id,
                        &req.source_sha256,
                        idx_u32,
                        &req.entries[idx],
                        is_dup,
                    ),
                )
                .await?;
            }
        }
    }
    let receipt = AcceptanceReceipt {
        record_kind: RECEIPT_KIND.to_owned(),
        contract_version: req.contract_version.clone(),
        receipt_id,
        import_id,
        intent_key: req.intent_key.clone(),
        request_sha256,
        source_sha256: req.source_sha256.clone(),
        account_id: req.account_id.clone(),
        preview_version: req.expected_preview_version,
        last_confirmed_version: next_ver,
        accepted_at_ms: req.accepted_at_ms,
        added_ids,
        duplicate_ids,
        report,
        totals_by_currency,
        unknown_accounts: req.unknown_accounts.clone(),
        replayed: false,
    };
    let rec_json = encode(&receipt)?;
    db.execute(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
         VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
        vec![
            org.into(),
            receipt.receipt_id.as_str().into(),
            req.connection_id.as_str().into(),
            accept_key(&req.intent_key).into(),
            rec_json.into(),
        ],
    )
    .await?;
    Ok(receipt)
}

/// CQRS query key for reading an account acceptance receipt by `intentKey`.
pub(crate) use aifina_treasury::statement_import::READ_RECEIPT_QUERY;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReceiptLookupRequest {
    intent_key: String,
    #[serde(default = "default_contract_version")]
    contract_version: String,
}

/// Dispatch `bank.statements.attempt.accept` from the shared bank storage router.
pub(crate) async fn accept_command(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: AcceptSelectionRequest = serde_json::from_str(raw).map_err(invalid)?;
    let receipt = accept_selection(db, ctx, &req).await?;
    encode(&receipt)
}

/// Dispatch `bank.statements.attempt.receipt` from the shared bank storage router.
pub(crate) async fn read_receipt_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: ReceiptLookupRequest = serde_json::from_str(raw).map_err(invalid)?;
    let (_, found) = read_acceptance_receipt_with_policy(
        db,
        ctx,
        &req.intent_key,
        &req.contract_version,
        &ImportContractPolicy::v2_enabled(),
    )
    .await?;
    match found {
        Some(rec) => encode(&rec),
        None => Ok("null".into()),
    }
}

#[cfg(test)]
#[path = "accept_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "accept_sqlite_durability_tests.rs"]
mod durability_tests;
