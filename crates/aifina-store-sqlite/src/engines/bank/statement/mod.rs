//! Bank command and query adapters shared by the PostgreSQL and standalone writers.
pub(crate) mod accept;
pub(crate) mod article;
mod balance;
pub(crate) mod dispute;
mod draft;
pub(crate) mod history;
pub(crate) mod intent;
pub(crate) mod lineage;
pub mod model;
pub mod posting_batch;
pub(crate) mod posting_queue;
pub(super) mod resolution;
pub(crate) mod selection_accept;
pub(crate) mod selection_review;
pub(crate) mod stage;
/// Persisted bank statement row codecs and SQL loaders.
pub use aifina_treasury::adapters::sql::statement_rows as rows;
use aifina_treasury::dedup::IncrementalPositionMode;

/// Resolve one persisted statement from the current organization's transaction.
pub async fn statement_row(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &PrefixedUlid,
) -> Result<Option<aifina_treasury::dedup::StatementRow>, ProblemDetails> {
    crate::engines::bank::treasury_shield::admitted(db, ctx, id.as_str()).await?;
    Ok(rows::load(
        db,
        ctx,
        "AND id=$2",
        vec![ctx.org_id.as_str().into(), id.as_str().into()],
    )
    .await?
    .pop())
}

use crate::engines::bank::storage::{encode, invalid};
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx,
    WireMoney, jcs_sha256_hex,
};
use aifina_ports::{RawBankStatementBatch, tabular::BankFileFormat};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::dedup::{StatementDedupEngine, StatementScope};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Reuse the ledger's currency-specific sealed account balance on the active transaction.
pub trait StatementStore:
    TaxStorePort + aifina_ports::DualDbSqlTx + crate::engines::bank::acquiring::AcquiringJournal
{
    /// Dialect expression for the active archive in tax_pack_install i.
    const PACK_HEX: &'static str;
    /// SQL expression resolving the configured bank-to-ledger account within an organization.
    const BANK_LEDGER_ACCOUNT: &'static str;
    /// Lock the budget before reading or changing its commitments.
    fn lock_budget(
        &mut self,
        org: &str,
        id: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send;
    /// Return whether table `name` exists in the active schema without aborting the transaction.
    fn has_table(
        &mut self,
        name: &str,
    ) -> impl std::future::Future<Output = Result<bool, ProblemDetails>> + Send;
    /// Read the statutory account's signed foreign-currency balance through the given day.
    fn account_balance(
        &mut self,
        org: &str,
        code: &str,
        currency: CurrencyCode,
        day: aifina_core::BusinessDate,
    ) -> impl std::future::Future<Output = Result<i64, ProblemDetails>> + Send;
    /// Persist a new local unsigned payment order draft on this transaction.
    fn create_payment_order_tx(
        &mut self,
        ctx: &TenantCtx,
        body: &str,
    ) -> impl std::future::Future<Output = Result<(), ProblemDetails>> + Send;
    /// Load a single statement row by ID on this transaction.
    fn load_statement_row_tx(
        &mut self,
        ctx: &TenantCtx,
        id: &PrefixedUlid,
    ) -> impl std::future::Future<
        Output = Result<Option<aifina_treasury::dedup::StatementRow>, ProblemDetails>,
    > + Send;
    /// Commit a document-linked posting group inside this active transaction.
    fn commit_posting_group_tx(
        &mut self,
        ctx: &TenantCtx,
        group: aifina_ledger::domain::journal::PostingGroup,
        key: &str,
        now: i64,
    ) -> impl std::future::Future<
        Output = Result<aifina_ledger::domain::journal::sealed::SealedGroup, ProblemDetails>,
    > + Send;
}

pub use aifina_treasury::adapters::bank::statement::{CATEGORIZE, IMPORT, SYNC, TRANSACTIONS};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportFile {
    connection_id: PaymentId,
    format: BankFileFormat,
    period: DateRange,
    file_base64: String,
}

pub(crate) struct Account {
    id: PrefixedUlid,
    currency: CurrencyCode,
    exponent: u8,
}

async fn accounts(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    connection: &PaymentId,
) -> Result<BTreeMap<String, Account>, ProblemDetails> {
    let mut result = BTreeMap::new();
    let registered = db
        .rows(
            "SELECT a.id,a.account_20,a.currency_code,CAST(c.minor_exponent AS TEXT) AS exponent
         FROM bnk_account a JOIN ref_currency c ON c.code=a.currency_code
         WHERE a.org_id=$1 AND a.connection_id=$2",
            vec![ctx.org_id.as_str().into(), connection.as_str().into()],
        )
        .await?;
    for row in registered {
        let get = |key| row.get(key).ok_or_else(|| invalid("account catalog"));
        let account = Account {
            id: get("id")?.parse().map_err(invalid)?,
            currency: get("currency_code")?.parse().map_err(invalid)?,
            exponent: get("exponent")?.parse().map_err(invalid)?,
        };
        if result.insert(get("account_20")?.clone(), account).is_some() {
            return Err(invalid("ambiguous account"));
        }
    }
    if result.is_empty() {
        return Err(invalid("unknown connection or currency"));
    }
    Ok(result)
}

pub(crate) async fn import_file(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let cmd: ImportFile = serde_json::from_str(raw).map_err(invalid)?;
    if !crate::engines::bank::storage::full_mode_enabled() {
        return Err(ProblemDetails::from_code(
            "aifina.bank.full_mode_disabled",
            "complete-mode statement import is disabled; stage file for manual review",
        )
        .with_status(409));
    }
    let mut staged = stage::parse_without_merge(
        db,
        ctx,
        &cmd.connection_id,
        cmd.format,
        cmd.period,
        &cmd.file_base64,
        false,
        None,
    )
    .await?;
    let mut imports = Vec::new();
    for (number, batch) in staged.batches {
        let account = staged
            .catalog
            .get(&number)
            .ok_or_else(|| invalid("unknown account"))?;
        let pairs = staged.evidence.remove(&number).unwrap_or_default();
        // FULL-01: refuse complete-mode merge when balance evidence does not cover every day in period.
        let expected_days = stage::enumerate_period_days(&batch.period);
        let all_days_covered =
            !expected_days.is_empty() && expected_days.iter().all(|d| pairs.contains_key(d));
        if !all_days_covered {
            return Err(ProblemDetails::from_code(
                "aifina.bank.incomplete_statement_period",
                "complete-mode import requires daily balance evidence for every day in period",
            )
            .with_status(422));
        }
        let envelope = staged
            .source
            .as_deref()
            .filter(|_| staged.envelopes.contains(&number));
        imports.push(merge(db, ctx, account, &batch, pairs, envelope, false).await?);
    }
    encode(
        &serde_json::json!({"aggregateId":staged.connection_id,"imports":imports,"unknownAccounts":staged.unknown_accounts}),
    )
}

pub(crate) async fn import_poll(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    connection: &PaymentId,
    batch: &RawBankStatementBatch,
) -> Result<String, ProblemDetails> {
    let catalog = accounts(db, ctx, connection).await?;
    let account = catalog
        .get(&batch.account20)
        .ok_or_else(|| invalid("provider returned a foreign account"))?;
    encode(&merge(db, ctx, account, batch, DailyPairs::new(), None, true).await?)
}

type DailyPairs = BTreeMap<BusinessDate, [WireMoney; 2]>;

async fn merge(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    account: &Account,
    batch: &RawBankStatementBatch,
    evidence: DailyPairs,
    envelope: Option<&str>,
    incremental: bool,
) -> Result<PaymentId, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let id = account.id.as_str();
    DateRange::new(batch.period.start(), batch.period.end()).map_err(invalid)?;
    let mut days = BTreeSet::from([batch.period.start(), batch.period.end()]);
    for e in &batch.entries {
        if e.booking_date < batch.period.start()
            || e.booking_date > batch.period.end()
            || e.amount.currency != account.currency
            || e.amount.minor < 0
        {
            return Err(invalid("inconsistent statement"));
        }
        days.insert(e.booking_date);
    }
    // Serialize cross-day hold promotion as well as natural day slots.
    db.lock(org, id).await?;
    let scope = StatementScope {
        org: ctx.org_id.clone(),
        account: account.id.clone(),
    };
    let start = batch.period.start();
    let end = batch.period.end();
    let window = DateRange::new(
        start.checked_add_days(-1).unwrap_or(start),
        end.checked_add_days(1).unwrap_or(end),
    )
    .map_err(invalid)?;
    let mut pairs = DailyPairs::new();
    for (day, pair) in balance::stored(db, &scope, window).await? {
        if pairs.insert(day, pair).is_some() {
            return Err(invalid("duplicate stored day"));
        }
    }
    days.extend(pairs.keys().copied());
    days.extend(evidence.keys().copied());
    for day in days {
        db.lock(org, &format!("{id}:{day}")).await?;
    }
    // Preserve historical source identities for intraday and single-day imports.
    let digest = if envelope.is_none() && (evidence.is_empty() || start == end) {
        jcs_sha256_hex(&(batch, evidence.get(&end)))
    } else {
        jcs_sha256_hex(&(batch, evidence.iter().collect::<Vec<_>>(), envelope))
    }
    .map_err(invalid)?;
    let prev=db.rows("SELECT id FROM bnk_statement_import WHERE org_id=$1 AND account_id=$2 AND source_sha256=$3",vec![org.into(),id.into(),digest.as_str().into()]).await?;
    let replay = prev.first().and_then(|r| r.get("id"));
    for (day, pair) in evidence {
        if day < start || day > end {
            return Err(invalid("balance outside statement"));
        }
        // Old receipts cannot overwrite newer corrected evidence.
        if replay.is_none() || !pairs.contains_key(&day) {
            pairs.insert(day, pair);
        }
    }
    let mut previous = None;
    for (&day, &[open, close]) in &pairs {
        if open.currency != account.currency
            || close.currency != account.currency
            || previous.is_some_and(|(next, last)| next == Some(day) && last != open)
        {
            return Err(invalid("inconsistent daily balances"));
        }
        previous = Some((day.checked_add_days(1).ok(), close));
    }
    pairs.retain(|day, _| *day >= start && *day <= end);
    let prior = rows::load(db, ctx, "AND account_id=$2", vec![org.into(), id.into()]).await?;
    let mut outcome;
    let (updated, resolved_ids) = if replay.is_some() {
        (&prior, &[][..])
    } else {
        if !incremental {
            // FULL-01: guard against silently re-binding a journal link across permuted
            // entries that lack stable external or payment-rail identifiers.
            ensure_unreferenced_order_not_permuted(&scope, &prior, &batch.entries)?;
        }
        let next_id = || PaymentId::generate().into();
        outcome = if incremental {
            StatementDedupEngine::merge_incremental(
                &scope,
                &prior,
                &batch.entries,
                IncrementalPositionMode::Unconfirmed,
                next_id,
            )
        } else {
            StatementDedupEngine::merge_complete_with_ids(&scope, &prior, &batch.entries, next_id)
        }
        .map_err(invalid)?;
        for day in pairs.keys() {
            StatementDedupEngine::close_day(&scope, *day, &mut outcome.rows);
        }
        (&outcome.rows, outcome.resolved_ids.as_slice())
    };
    for (day, pair) in pairs {
        balance::reconcile(db, &scope, day, &pair, updated).await?;
    }
    if let Some(old) = replay {
        return old.parse().map_err(invalid);
    }
    let receipt = PaymentId::generate();
    db.execute("INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES($1,$2,$3,$4,$5,$6)",vec![org.into(),receipt.as_str().into(),id.into(),digest.as_str().into(),batch.period.start().to_string().into(),batch.period.end().to_string().into()]).await?;
    let prior_by_id: BTreeMap<_, _> = prior.iter().map(|r| (&r.id, r)).collect();
    for row in updated {
        if prior_by_id.get(&row.id) != Some(&row) {
            db.lock(org, row.id.as_str()).await?;
            rows::save(db, row, &receipt).await?;
        }
    }
    let source_kind = if incremental { "API_POLL" } else { "FILE" };
    let conn_id = crate::engines::bank::storage::optional_row(
        db,
        "SELECT connection_id FROM bnk_account WHERE org_id=$1 AND id=$2",
        vec![org.into(), id.into()],
    )
    .await?
    .and_then(|mut r| r.remove("connection_id"));
    if let Some(conn_id) = conn_id.as_deref() {
        for (idx, (e, tx_id)) in batch.entries.iter().zip(resolved_ids).enumerate() {
            let is_replay = prior_by_id.contains_key(tx_id);
            let line_index = u32::try_from(idx).map_err(invalid)?;
            lineage::append_source(
                db,
                ctx,
                conn_id,
                tx_id,
                lineage::MovementSourceRef::from_entry(
                    source_kind,
                    receipt.as_str(),
                    &digest,
                    line_index,
                    e,
                    is_replay,
                ),
            )
            .await?;
        }
    }
    for (e, tx_id) in batch.entries.iter().zip(resolved_ids) {
        if e.status == aifina_ports::BankStatementEntryStatus::PostedSettled && !e.is_credit {
            crate::engines::bank::treasury_shield::reconcile(db, ctx, id, tx_id.as_str(), e)
                .await?;
        }
    }
    Ok(receipt)
}

/// Project the authenticated organization's transactions using canonical money and B30 draft links.
pub(crate) async fn transactions(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
) -> Result<String, ProblemDetails> {
    crate::engines::bank::storage::scope(db, ctx).await?;
    let list = rows::load(db, ctx, "", vec![ctx.org_id.as_str().into()]).await?;
    let has_drafts = db.has_table("doc_draft_entry").await?;
    let has_jobs = db.has_table("bnk_sync_job").await?;
    let articles = if has_jobs {
        article::load_all(db, ctx.org_id.as_str()).await?
    } else {
        BTreeMap::new()
    };
    let mut items = Vec::with_capacity(list.len());
    for row in &list {
        let draft_link = if has_drafts {
            draft::read_draft_link(db, ctx.org_id.as_str(), row.id.as_str()).await?
        } else {
            None
        };
        let history = articles.get(row.id.as_str());
        items.push(view(row, draft_link.as_ref(), history));
    }
    encode(&items)
}

// The statement wire shape is a host projection: aifina-treasury is a strict domain crate
// (lint L10 forbids untyped JSON in its public signatures), so it lives next to its only caller.
fn view(
    row: &aifina_treasury::dedup::StatementRow,
    draft_link: Option<&draft::DraftLink>,
    article_history: Option<&article::ArticleHistory>,
) -> serde_json::Value {
    let link = draft_link.map(|link| {
        let mut obj = serde_json::json!({
            "draftId": link.draft_id,
            "statementTxId": row.id,
            "status": link.status,
            "revision": link.revision,
            "journalEntryId": link.journal_entry_id,
            "accountCode": link
                .proposed_fields
                .get("accountCode")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        });
        if let Some(contract_id) = link
            .proposed_fields
            .get("contractId")
            .filter(|v| !v.is_null())
        {
            obj["contractId"] = contract_id.clone();
        }
        obj
    });
    let article_version = article_history.map_or(0, |h| h.current_version);
    let article_revisions = article_history.map_or(&[][..], |h| h.revisions.as_slice());
    serde_json::json!({
        "id": row.id,
        "accountId": row.scope.account,
        "entry": row.entry,
        "expired": row.expired,
        "journalEntryId": row.journal_entry_id,
        "draftLink": link,
        "articleVersion": article_version,
        "articleRevisions": article_revisions,
    })
}

pub use aifina_treasury::adapters::bank::check_close;
pub(crate) use draft::categorize;

fn has_stable_ref(entry: &aifina_ports::RawBankStatementEntry) -> bool {
    (!entry.provider_tx_id_mutable && !entry.external_entry_id.trim().is_empty())
        || entry
            .sbp_trx_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
}

fn ensure_unreferenced_order_not_permuted(
    scope: &StatementScope,
    prior: &[aifina_treasury::dedup::StatementRow],
    incoming: &[aifina_ports::RawBankStatementEntry],
) -> Result<(), ProblemDetails> {
    let mut prior_groups = BTreeMap::<String, Vec<&aifina_treasury::dedup::StatementRow>>::new();
    for row in prior {
        if !has_stable_ref(&row.entry) {
            prior_groups
                .entry(row.econ_fp_sha256.clone())
                .or_default()
                .push(row);
        }
    }
    let mut incoming_groups = BTreeMap::<String, Vec<&aifina_ports::RawBankStatementEntry>>::new();
    for entry in incoming {
        if !has_stable_ref(entry) {
            let fp = aifina_treasury::dedup::econ_fp_sha256(scope, entry).map_err(invalid)?;
            incoming_groups.entry(fp).or_default().push(entry);
        }
    }
    for (fp, mut existing_rows) in prior_groups {
        if existing_rows.len() <= 1 || existing_rows.iter().all(|r| r.journal_entry_id.is_none()) {
            continue;
        }
        existing_rows.sort_by_key(|r| r.entry.occurrence_seq);
        let Some(new_entries) = incoming_groups.get(&fp) else {
            continue;
        };
        let old_markers: Vec<(&str, &str)> = existing_rows
            .iter()
            .map(|r| (r.entry.external_entry_id.as_str(), r.entry.purpose.as_str()))
            .collect();
        let new_markers: Vec<(&str, &str)> = new_entries
            .iter()
            .map(|e| (e.external_entry_id.as_str(), e.purpose.as_str()))
            .collect();
        // If the exact same set of markers arrives in a different order (or truncated),
        // positional slot matching would silently shift the journal link onto another item.
        if old_markers != new_markers {
            return Err(ProblemDetails::from_code(
                "aifina.bank.unproven_statement_order",
                "reordered entries without stable references cannot use complete-mode merge",
            )
            .with_status(409));
        }
    }
    Ok(())
}

#[cfg(test)]
mod complete_mode_tests;
#[cfg(test)]
mod tests;
