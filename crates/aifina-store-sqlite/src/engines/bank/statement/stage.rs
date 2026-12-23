//! Isolated bank file parsing and zero-write preview staging.
use super::{Account, DailyPairs, accounts, rows};
use crate::engines::bank::storage::{encode, invalid};
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, PaymentId, ProblemDetails, TenantCtx, WireMoney,
    jcs_sha256_hex,
};
use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
use aifina_ports::{
    RawBankStatementBatch, RawBankStatementEntry,
    tabular::{BankFileCatalog, BankFileFormat, BankStatementParserPort},
};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::{
    dedup::{StatementRow, StatementScope, econ_fp_sha256},
    statement_import::{
        AccountAttemptResult, AttemptLineSummary, AttemptSourceKind, AttemptState, ClientChannel,
        CoverageStatus, CurrencyTotals, EntryDisposition, INTERACTIVE_IMPORT_VERSION,
        ImportAttemptView, ImportContractPolicy,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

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
}

fn default_version() -> String {
    INTERACTIVE_IMPORT_VERSION.to_owned()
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
}

/// Parse a bank statement inside the isolated worker without touching ledger or statement rows.
pub(crate) async fn parse_without_merge(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    format: BankFileFormat,
    period: DateRange,
    file_base64: &str,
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
    })
}

/// Stage and classify a file into an `ImportAttemptView` with zero account or journal writes.
pub(crate) async fn stage_file_preview(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    policy: &ImportContractPolicy,
    worker_override: Option<PathBuf>,
) -> Result<String, ProblemDetails> {
    let req: StageFileRequest = serde_json::from_str(raw).map_err(invalid)?;
    policy.negotiate(ClientChannel::WebOpenApi, &req.contract_version, true)?;
    let staged = parse_without_merge(
        db,
        ctx,
        &req.connection_id,
        req.format,
        req.period,
        &req.file_base64,
        worker_override,
    )
    .await?;
    let mut results = Vec::new();
    let mut account_numbers: BTreeSet<String> = staged.batches.keys().cloned().collect();
    account_numbers.extend(staged.evidence.keys().cloned());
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
        results.push(classify_account(
            &scope,
            account_id,
            &number,
            account.currency,
            entries,
            pairs,
            &staged.period,
            &prior,
        )?);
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
    let view = ImportAttemptView {
        contract_version: req.contract_version,
        attempt_id: PaymentId::generate(),
        intent_key: req
            .intent_key
            .unwrap_or_else(|| format!("stage-{}", PaymentId::generate())),
        preview_version: 1,
        state: AttemptState::Reviewed,
        source_kind: AttemptSourceKind::File,
        period: staged.period,
        accounts: results,
        legacy_fallback_used: false,
    };
    encode(&view)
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
    let has_any_pair = pairs.is_some_and(|p| !p.is_empty());
    let empty_confirmed = entries.is_empty()
        && pairs.is_some_and(|p| !p.is_empty() && p.values().all(|[open, close]| open == close));
    let coverage = if !has_any_pair {
        CoverageStatus::MissingEvidence
    } else if empty_confirmed {
        CoverageStatus::ConfirmedEmptyDay
    } else if has_problem {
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
