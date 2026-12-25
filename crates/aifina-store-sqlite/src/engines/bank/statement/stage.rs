//! Isolated bank file parsing, durable zero-write preview staging, and cancellation.
use super::{Account, DailyPairs, accounts, rows};
use crate::engines::bank::storage::{encode, encode_value, invalid, optional_row};
use aifina_core::{
    ActorId, BusinessDate, CurrencyCode, DateRange, PaymentId, ProblemDetails, TenantCtx,
    WireMoney, jcs_sha256_hex,
};
use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
use aifina_ports::{
    RawBankStatementBatch, RawBankStatementEntry,
    tabular::{
        BankFileCatalog, BankFileFormat, BankStatementParserPort, ParsedStatementLineError,
        ParsedStatementSection,
    },
};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::{
    dedup::{StatementRow, StatementScope, econ_fp_sha256},
    statement_import::{
        AccountAttemptResult, AttemptLineSummary, AttemptSourceKind, AttemptState, ClientChannel,
        CoverageStatus, CurrencyTotals, EntryDisposition, INTERACTIVE_IMPORT_VERSION,
        ImportAttemptView, ImportContractPolicy, TransitionOwner, validate_transition,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

const STAGE_PREFIX: &str = "stage:";
const STAGE_RECORD_KIND: &str = "STATEMENT_FILE_STAGE";
const DEFAULT_BANK_TIMEZONE: &str = "Europe/Moscow";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StageFileRequest {
    connection_id: PaymentId,
    format: BankFileFormat,
    period: DateRange,
    file_base64: String,
    #[serde(default)]
    intent_key: Option<String>,
    #[serde(default = "default_version")]
    contract_version: String,
    #[serde(default)]
    supersedes_intent_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CancelRequest {
    intent_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StageLookupRequest {
    intent_key: String,
}

fn default_version() -> String {
    INTERACTIVE_IMPORT_VERSION.to_owned()
}

pub(crate) fn stage_key(intent_key: &str) -> String {
    format!("{STAGE_PREFIX}{intent_key}")
}

/// Durable staged file attempt persisted in `bnk_sync_job` with zero account mutations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StagedFileRecord {
    pub(crate) record_kind: String,
    pub(crate) contract_version: String,
    pub(crate) attempt_id: PaymentId,
    pub(crate) intent_key: String,
    pub(crate) org_id: String,
    pub(crate) actor_id: ActorId,
    pub(crate) connection_id: PaymentId,
    pub(crate) format: BankFileFormat,
    pub(crate) source_sha256: String,
    pub(crate) source_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) supersedes_attempt_id: Option<PaymentId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) sections: Vec<ParsedStatementSection>,
    pub(crate) raw_batches: Vec<RawBankStatementBatch>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) daily_balances: BTreeMap<String, BTreeMap<String, [WireMoney; 2]>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) line_errors: Vec<ParsedStatementLineError>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) missing_dates: BTreeMap<String, Vec<String>>,
    pub(crate) attempt: ImportAttemptView,
}

/// Side-effect-free parsed bank file ready for either review or explicit merge.
pub(crate) struct StagedBankFile {
    pub(crate) connection_id: PaymentId,
    pub(crate) period: DateRange,
    pub(crate) catalog: BTreeMap<String, Account>,
    pub(crate) envelopes: BTreeSet<String>,
    pub(crate) source: Option<String>,
    pub(crate) batches: BTreeMap<String, RawBankStatementBatch>,
    pub(crate) evidence: BTreeMap<String, DailyPairs>,
    pub(crate) unknown_accounts: Vec<String>,
    pub(crate) sections: Vec<ParsedStatementSection>,
    pub(crate) line_errors: Vec<ParsedStatementLineError>,
}

/// Parse a bank statement inside the isolated worker without touching ledger or statement rows.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn parse_without_merge(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    format: BankFileFormat,
    period: DateRange,
    file_base64: &str,
    collect_line_errors: bool,
    worker_override: Option<PathBuf>,
) -> Result<StagedBankFile, ProblemDetails> {
    DateRange::new(period.start(), period.end()).map_err(invalid)?;
    let max_b64 = aifina_parser_sandbox::ipc::MAX_IPC_FRAME_BYTES.div_ceil(3) * 4;
    if file_base64.len() > max_b64 {
        return Err(ProblemDetails::from_code(
            "aifina.bank.statement_too_large",
            "statement exceeds worker capacity",
        )
        .with_status(413));
    }
    let bytes = STANDARD.decode(file_base64).map_err(invalid)?;
    if bytes.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.bank.empty_statement_file",
            "statement file is empty (ZERO_LENGTH)",
        )
        .with_status(422));
    }
    let catalog = accounts(db, ctx, connection_id).await?;
    let request = BankFileCatalog {
        format,
        period,
        accounts: catalog
            .iter()
            .map(|(n, a)| (n.clone(), (a.currency, a.exponent)))
            .collect(),
        collect_line_errors,
    };
    let worker = worker_override
        .or_else(resolve_parser_worker_binary)
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.parser.unavailable", "parser worker unavailable")
                .with_status(503)
        })?;
    let file = SandboxedParserHost::new(worker, None).parse_statement(&request, &bytes)?;
    let envelopes: BTreeSet<_> = file
        .batches
        .iter()
        .filter(|b| format == BankFileFormat::ClientBank && b.period.start() != b.period.end())
        .map(|b| b.account20.clone())
        .collect();
    let source = (!envelopes.is_empty())
        .then(|| jcs_sha256_hex(&file_base64))
        .transpose()
        .map_err(invalid)?;
    let mut batches = BTreeMap::<String, RawBankStatementBatch>::new();
    for batch in file.batches {
        if let Some(prior) = batches.get_mut(&batch.account20) {
            prior.period = DateRange::new(
                prior.period.start().min(batch.period.start()),
                prior.period.end().max(batch.period.end()),
            )
            .map_err(invalid)?;
            prior.entries.extend(batch.entries);
        } else {
            batches.insert(batch.account20.clone(), batch);
        }
    }
    let mut evidence = BTreeMap::<String, DailyPairs>::new();
    for (key, pair) in file.daily_balances {
        let (number, date) = key.rsplit_once(':').ok_or_else(|| invalid("balance key"))?;
        let day = BusinessDate::parse(date).map_err(invalid)?;
        evidence.entry(number.into()).or_default().insert(day, pair);
    }
    Ok(StagedBankFile {
        connection_id: connection_id.clone(),
        period,
        catalog,
        envelopes,
        source,
        batches,
        evidence,
        unknown_accounts: file.unknown_accounts,
        sections: file.sections,
        line_errors: file.line_errors,
    })
}

pub(crate) fn enumerate_period_days(period: &DateRange) -> Vec<BusinessDate> {
    let mut days = Vec::new();
    let mut cur = period.start();
    while cur <= period.end() {
        days.push(cur);
        match cur.checked_add_days(1) {
            Ok(next) => cur = next,
            Err(_) => break,
        }
    }
    days
}

pub(crate) async fn load_staged_file(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<Option<StagedFileRecord>, ProblemDetails> {
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![ctx.org_id.as_str().into(), stage_key(intent_key).into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row
        .get("request_jcs")
        .ok_or_else(|| invalid("staged file"))?;
    let rec: StagedFileRecord = serde_json::from_str(raw).map_err(invalid)?;
    if rec.record_kind != STAGE_RECORD_KIND || rec.org_id != ctx.org_id.as_str() {
        return Ok(None);
    }
    Ok(Some(rec))
}

/// Stage and persist a file preview with zero account, balance, or journal writes.
pub(crate) async fn stage_file_preview(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    policy: &ImportContractPolicy,
    worker_override: Option<PathBuf>,
) -> Result<String, ProblemDetails> {
    let req: StageFileRequest = serde_json::from_str(raw).map_err(invalid)?;
    policy.negotiate(ClientChannel::WebOpenApi, &req.contract_version, true)?;
    if !crate::engines::bank::storage::file_format_allowed(req.format) {
        return Err(ProblemDetails::from_code(
            "aifina.bank.format_disabled",
            format!(
                "statement format {:?} is disabled for new staging",
                req.format
            ),
        )
        .with_status(409));
    }
    let intent_key = req
        .intent_key
        .unwrap_or_else(|| format!("stage-{}", PaymentId::generate()));
    if intent_key.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let source_sha256 =
        jcs_sha256_hex(&(&req.format, &req.period, &req.file_base64)).map_err(invalid)?;

    // Idempotent lookup: return the exact persisted attempt on identical replay.
    if let Some(existing) = load_staged_file(db, ctx, &intent_key).await? {
        if existing.actor_id != ctx.actor_id {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "staged attempt belongs to another actor",
            )
            .with_status(403));
        }
        if existing.source_sha256 != source_sha256 {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "intentKey already staged with different source payload",
            )
            .with_status(409));
        }
        return encode(&existing.attempt);
    }

    let (source_version, preview_version, supersedes_attempt_id) =
        if let Some(prev_key) = req.supersedes_intent_key.as_deref() {
            let prev = load_staged_file(db, ctx, prev_key).await?.ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.bank.attempt_not_found",
                    "superseded attempt not found in organization scope",
                )
                .with_status(404)
            })?;
            if prev.actor_id != ctx.actor_id {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.access_denied",
                    "cannot supersede another actor's attempt",
                )
                .with_status(403));
            }
            (
                prev.source_version.saturating_add(1),
                prev.attempt.preview_version.saturating_add(1),
                Some(prev.attempt_id),
            )
        } else {
            (1, 1, None)
        };

    let staged = parse_without_merge(
        db,
        ctx,
        &req.connection_id,
        req.format,
        req.period,
        &req.file_base64,
        true,
        worker_override,
    )
    .await?;
    let mut results = Vec::new();
    let mut missing_dates = BTreeMap::new();
    let mut account_numbers: BTreeSet<String> = staged.batches.keys().cloned().collect();
    account_numbers.extend(staged.evidence.keys().cloned());
    let expected_days = enumerate_period_days(&staged.period);
    for number in account_numbers {
        let Some(account) = staged.catalog.get(&number) else {
            results.push(AccountAttemptResult {
                account_id: None,
                account20: number,
                unknown_account: true,
                coverage: CoverageStatus::MissingEvidence,
                totals_by_currency: BTreeMap::new(),
                items: Vec::new(),
                receipt_id: None,
            });
            continue;
        };
        let entries = staged
            .batches
            .get(&number)
            .map(|b| b.entries.as_slice())
            .unwrap_or(&[]);
        let pairs = staged.evidence.get(&number);
        let missing: Vec<String> = expected_days
            .iter()
            .filter(|d| !pairs.is_some_and(|p| p.contains_key(d)))
            .map(ToString::to_string)
            .collect();
        if !missing.is_empty() {
            missing_dates.insert(number.clone(), missing);
        }
        let prior = rows::load(
            db,
            ctx,
            "AND account_id=$2",
            vec![ctx.org_id.as_str().into(), account.id.as_str().into()],
        )
        .await?;
        let scope = StatementScope {
            org: ctx.org_id.clone(),
            account: account.id.clone(),
        };
        let account_id: PaymentId = account.id.as_str().parse().map_err(invalid)?;
        let mut classified = classify_account(
            &scope,
            account_id,
            &number,
            account.currency,
            entries,
            pairs,
            &staged.period,
            &prior,
        )?;
        // Attach localized parser errors belonging to this account as rejected lines.
        let mut next_idx = u32::try_from(classified.items.len()).unwrap_or(u32::MAX);
        for err in staged
            .line_errors
            .iter()
            .filter(|e| e.account20.as_deref() == Some(number.as_str()))
        {
            classified.items.push(AttemptLineSummary {
                line_index: next_idx,
                disposition: EntryDisposition::Rejected,
                selected: false,
                reason_code: Some(err.code.clone()),
                statement_tx_id: None,
            });
            next_idx = next_idx.saturating_add(1);
            if classified.coverage == CoverageStatus::Complete {
                classified.coverage = CoverageStatus::Partial;
            }
        }
        results.push(classified);
    }
    for unknown in staged.unknown_accounts {
        if !results.iter().any(|r| r.account20 == unknown) {
            results.push(AccountAttemptResult {
                account_id: None,
                account20: unknown,
                unknown_account: true,
                coverage: CoverageStatus::MissingEvidence,
                totals_by_currency: BTreeMap::new(),
                items: Vec::new(),
                receipt_id: None,
            });
        }
    }
    let attempt_id = PaymentId::generate();
    let view = ImportAttemptView {
        contract_version: req.contract_version.clone(),
        attempt_id: attempt_id.clone(),
        intent_key: intent_key.clone(),
        preview_version,
        state: AttemptState::Reviewed,
        source_kind: AttemptSourceKind::File,
        period: staged.period,
        connection_id: Some(req.connection_id.clone()),
        bank_timezone: Some(DEFAULT_BANK_TIMEZONE.to_owned()),
        source_sha256: Some(source_sha256.clone()),
        source_version,
        supersedes_attempt_id: supersedes_attempt_id.clone(),
        accounts: results,
        legacy_fallback_used: false,
    };
    let daily_balances = staged
        .evidence
        .into_iter()
        .map(|(acc, map)| {
            let days = map
                .into_iter()
                .map(|(d, pair)| (d.to_string(), pair))
                .collect();
            (acc, days)
        })
        .collect();
    let record = StagedFileRecord {
        record_kind: STAGE_RECORD_KIND.to_owned(),
        contract_version: req.contract_version,
        attempt_id: attempt_id.clone(),
        intent_key: intent_key.clone(),
        org_id: ctx.org_id.as_str().to_owned(),
        actor_id: ctx.actor_id.clone(),
        connection_id: req.connection_id.clone(),
        format: req.format,
        source_sha256,
        source_version,
        supersedes_attempt_id,
        sections: staged.sections,
        raw_batches: staged.batches.into_values().collect(),
        daily_balances,
        line_errors: staged.line_errors,
        missing_dates,
        attempt: view.clone(),
    };
    let encoded_record = encode(&record)?;
    // Persisted with state='DONE' so background sync workers never claim staged file records.
    db.execute(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
         VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
        vec![
            ctx.org_id.as_str().into(),
            attempt_id.as_str().into(),
            req.connection_id.as_str().into(),
            stage_key(&intent_key).into(),
            encoded_record.into(),
        ],
    )
    .await?;
    encode(&view)
}

/// Cancel a staged file preview without creating any movements, daily totals, or drafts.
pub(crate) async fn cancel_command(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: CancelRequest = serde_json::from_str(raw).map_err(invalid)?;
    if req.intent_key.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let mut rec = load_staged_file(db, ctx, &req.intent_key)
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.bank.attempt_not_found",
                "staged attempt not found in organization scope",
            )
            .with_status(404)
        })?;
    if rec.actor_id != ctx.actor_id {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "cannot cancel another actor's attempt",
        )
        .with_status(403));
    }
    validate_transition(
        rec.attempt.state,
        AttemptState::Cancelled,
        TransitionOwner::User,
    )?;
    rec.attempt.state = AttemptState::Cancelled;
    rec.attempt.preview_version = rec.attempt.preview_version.saturating_add(1);
    let encoded = encode(&rec)?;
    let changed = db
        .execute(
            "UPDATE bnk_sync_job SET request_jcs=$1 WHERE org_id=$2 AND request_key=$3 AND job_kind='STATEMENT'",
            vec![
                encoded.into(),
                ctx.org_id.as_str().into(),
                stage_key(&req.intent_key).into(),
            ],
        )
        .await?;
    if changed != 1 {
        return Err(invalid("cancel update"));
    }
    encode(&rec.attempt)
}

/// Read back a persisted staged file attempt with sections, raw entries, and line errors.
pub(crate) async fn lookup_staged_file(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: StageLookupRequest = serde_json::from_str(raw).map_err(invalid)?;
    if req.intent_key.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let Some(rec) = load_staged_file(db, ctx, &req.intent_key).await? else {
        return Ok("null".into());
    };
    if rec.actor_id != ctx.actor_id {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "staged attempt belongs to another actor",
        )
        .with_status(403));
    }
    encode_value(&json!({
        "aggregateId": rec.attempt_id,
        "connectionId": rec.connection_id,
        "intentKey": rec.intent_key,
        "mode": "FILE_STAGE",
        "format": rec.format,
        "status": rec.attempt.state,
        "sourceVersion": rec.source_version,
        "supersedesAttemptId": rec.supersedes_attempt_id,
        "sourceSha256": rec.source_sha256,
        "sections": rec.sections,
        "rawBatches": rec.raw_batches,
        "lineErrors": rec.line_errors,
        "missingDates": rec.missing_dates,
        "attempt": rec.attempt,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn classify_account(
    scope: &StatementScope,
    account_id: PaymentId,
    account20: &str,
    currency: CurrencyCode,
    entries: &[RawBankStatementEntry],
    pairs: Option<&DailyPairs>,
    period: &DateRange,
    prior: &[StatementRow],
) -> Result<AccountAttemptResult, ProblemDetails> {
    let mut by_provider = BTreeMap::<&str, &StatementRow>::new();
    let mut by_rail = BTreeMap::<&str, &StatementRow>::new();
    let mut by_fp = BTreeMap::<&str, Vec<&StatementRow>>::new();
    for r in prior {
        if !r.entry.provider_tx_id_mutable && !r.entry.external_entry_id.trim().is_empty() {
            by_provider.insert(r.entry.external_entry_id.as_str(), r);
        }
        if let Some(rail) = r
            .entry
            .sbp_trx_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            by_rail.insert(rail, r);
        }
        by_fp.entry(r.econ_fp_sha256.as_str()).or_default().push(r);
    }
    let zero = || CurrencyTotals {
        new_inflow: WireMoney::new(0, currency),
        new_outflow: WireMoney::new(0, currency),
        duplicate_inflow: WireMoney::new(0, currency),
        duplicate_outflow: WireMoney::new(0, currency),
    };
    let mut totals = zero();
    let mut has_problem = false;
    let mut items = Vec::with_capacity(entries.len());
    for (idx, e) in entries.iter().enumerate() {
        let line_index = u32::try_from(idx).map_err(invalid)?;
        if e.booking_date < period.start()
            || e.booking_date > period.end()
            || e.amount.currency != currency
            || e.amount.minor < 0
        {
            has_problem = true;
            items.push(AttemptLineSummary {
                line_index,
                disposition: EntryDisposition::Rejected,
                selected: false,
                reason_code: Some("invalid_line_scope_or_amount".into()),
                statement_tx_id: None,
            });
            continue;
        }
        let fp = econ_fp_sha256(scope, e).map_err(invalid)?;
        let stable_match = (!e.provider_tx_id_mutable && !e.external_entry_id.trim().is_empty())
            .then(|| by_provider.get(e.external_entry_id.as_str()).copied())
            .flatten()
            .or_else(|| {
                e.sbp_trx_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .and_then(|k| by_rail.get(k).copied())
            });
        let (disposition, reason_code, tx_id) = if let Some(existing) = stable_match {
            if existing.entry.amount != e.amount || existing.entry.is_credit != e.is_credit {
                has_problem = true;
                (
                    EntryDisposition::PendingReview,
                    Some("stable_id_amount_conflict".into()),
                    Some(existing.id.as_str().parse().map_err(invalid)?),
                )
            } else {
                add_amount(&mut totals, false, e.is_credit, e.amount.minor)?;
                (
                    EntryDisposition::Duplicate,
                    None,
                    Some(existing.id.as_str().parse().map_err(invalid)?),
                )
            }
        } else if by_fp.contains_key(fp.as_str()) {
            has_problem = true;
            (
                EntryDisposition::PendingReview,
                Some("ambiguous_economic_match".into()),
                None,
            )
        } else if e.purpose.trim().is_empty() {
            has_problem = true;
            (
                EntryDisposition::PendingReview,
                Some("missing_article".into()),
                None,
            )
        } else {
            add_amount(&mut totals, true, e.is_credit, e.amount.minor)?;
            (EntryDisposition::New, None, None)
        };
        items.push(AttemptLineSummary {
            line_index,
            disposition,
            selected: matches!(disposition, EntryDisposition::New),
            reason_code,
            statement_tx_id: tx_id,
        });
    }
    let expected_days = enumerate_period_days(period);
    let covered_days = expected_days
        .iter()
        .filter(|d| pairs.is_some_and(|p| p.contains_key(d)))
        .count();
    let has_any_pair = covered_days > 0;
    let all_days_covered = !expected_days.is_empty() && covered_days == expected_days.len();
    let empty_confirmed = entries.is_empty()
        && all_days_covered
        && expected_days
            .iter()
            .all(|d| pairs.is_some_and(|p| p.get(d).is_some_and(|[open, close]| open == close)));
    let coverage = if !has_any_pair {
        CoverageStatus::MissingEvidence
    } else if empty_confirmed {
        CoverageStatus::ConfirmedEmptyDay
    } else if !all_days_covered || has_problem {
        CoverageStatus::Partial
    } else {
        CoverageStatus::Complete
    };
    let mut totals_by_currency = BTreeMap::new();
    totals_by_currency.insert(currency.as_str().to_owned(), totals);
    Ok(AccountAttemptResult {
        account_id: Some(account_id),
        account20: account20.to_owned(),
        unknown_account: false,
        coverage,
        totals_by_currency,
        items,
        receipt_id: None,
    })
}

fn add_amount(
    totals: &mut CurrencyTotals,
    is_new: bool,
    is_credit: bool,
    minor: i64,
) -> Result<(), ProblemDetails> {
    let slot = match (is_new, is_credit) {
        (true, true) => &mut totals.new_inflow,
        (true, false) => &mut totals.new_outflow,
        (false, true) => &mut totals.duplicate_inflow,
        (false, false) => &mut totals.duplicate_outflow,
    };
    slot.minor = slot
        .minor
        .checked_add(minor)
        .ok_or_else(|| invalid("overflow"))?;
    Ok(())
}

#[cfg(test)]
#[path = "stage_tests.rs"]
mod tests;
