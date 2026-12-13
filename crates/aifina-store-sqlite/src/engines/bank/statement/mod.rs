//! Bank command and query adapters shared by the PostgreSQL and standalone writers.
mod balance;
mod draft;
pub mod model;
pub(super) mod resolution;
/// Persisted bank statement row codecs and SQL loaders.
pub use aifina_treasury::adapters::sql::statement_rows as rows;
use aifina_treasury::dedup::poll;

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
use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
use aifina_ports::{
    RawBankStatementBatch,
    tabular::{BankFileCatalog, BankFileFormat, BankStatementParserPort},
};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::dedup::{StatementDedupEngine, StatementScope};
use base64::{Engine, engine::general_purpose::STANDARD};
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
}

/// Import a sandboxed file into the authenticated organization.
pub const IMPORT: &str = "bank.statements.import_file";
/// Queue a pull from a registered connection.
pub const SYNC: &str = "bank.connections.sync";
/// Create an accounting draft for a settled transaction.
pub const CATEGORIZE: &str = "bank.transactions.categorize";
/// Scoped statement transaction projection.
pub const TRANSACTIONS: &str = "bank.transactions";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportFile {
    connection_id: PaymentId,
    format: BankFileFormat,
    period: DateRange,
    file_base64: String,
}

struct Account {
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
    DateRange::new(cmd.period.start(), cmd.period.end()).map_err(invalid)?;
    let catalog = accounts(db, ctx, &cmd.connection_id).await?;
    let request = BankFileCatalog {
        format: cmd.format,
        period: cmd.period,
        accounts: catalog
            .iter()
            .map(|(n, a)| (n.clone(), (a.currency, a.exponent)))
            .collect(),
    };
    if cmd.file_base64.len() > aifina_parser_sandbox::ipc::MAX_IPC_FRAME_BYTES.div_ceil(3) * 4 {
        return Err(invalid("statement exceeds worker capacity"));
    }
    let worker = resolve_parser_worker_binary().ok_or_else(|| {
        ProblemDetails::from_code("aifina.parser.unavailable", "parser worker unavailable")
            .with_status(503)
    })?;
    let file = SandboxedParserHost::new(worker, None).parse_statement(
        &request,
        &STANDARD.decode(&cmd.file_base64).map_err(invalid)?,
    )?;
    // Outer totals are validated in isolation but deliberately absent from
    // daily_balances. Bind these accounts to the source file as well.
    let envelopes: BTreeSet<_> = file
        .batches
        .iter()
        .filter(|b| cmd.format == BankFileFormat::ClientBank && b.period.start() != b.period.end())
        .map(|b| b.account20.clone())
        .collect();
    let source = (!envelopes.is_empty())
        .then(|| jcs_sha256_hex(&cmd.file_base64))
        .transpose()
        .map_err(invalid)?;
    let mut imports = Vec::new();
    // A file can contain several dated sections for one account. Merge movements
    // together before applying any final-day hold expiration.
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
    for (number, batch) in batches {
        let account = catalog
            .get(&number)
            .ok_or_else(|| invalid("unknown account"))?;
        let pairs = evidence.remove(&number).unwrap_or_default();
        let envelope = source.as_deref().filter(|_| envelopes.contains(&number));
        imports.push(merge(db, ctx, account, &batch, pairs, envelope, false).await?);
    }
    encode(
        &serde_json::json!({"aggregateId":cmd.connection_id,"imports":imports,"unknownAccounts":file.unknown_accounts}),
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
    let aligned = (incremental && replay.is_none())
        .then(|| poll::align(&scope, &prior, &batch.entries))
        .transpose()
        .map_err(invalid)?;
    let mut merged;
    let updated = if replay.is_some() {
        &prior
    } else {
        merged = StatementDedupEngine::merge(
            &scope,
            &prior,
            aligned
                .as_ref()
                .map_or(&batch.entries, |page| &page.entries),
            || PaymentId::generate().into(),
        )
        .map_err(invalid)?;
        for day in pairs.keys() {
            StatementDedupEngine::close_day(&scope, *day, &mut merged);
        }
        &merged
    };
    for (day, pair) in pairs {
        balance::reconcile(db, &scope, day, &pair, updated).await?;
    }
    if let Some(old) = replay {
        return old.parse().map_err(invalid);
    }
    let receipt = PaymentId::generate();
    db.execute("INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES($1,$2,$3,$4,$5,$6)",vec![org.into(),receipt.as_str().into(),id.into(),digest.into(),batch.period.start().to_string().into(),batch.period.end().to_string().into()]).await?;
    for (i, row) in updated.iter().enumerate() {
        if prior.get(i) != Some(row) {
            db.lock(org, row.id.as_str()).await?;
            rows::save(db, row, &receipt).await?;
        }
    }
    let outgoing = |e: &aifina_ports::RawBankStatementEntry| {
        e.status == aifina_ports::BankStatementEntryStatus::PostedSettled && !e.is_credit
    };
    if !batch.entries.iter().any(outgoing) {
        return Ok(receipt);
    }
    let mut identities = BTreeMap::new();
    for row in updated {
        let e = &row.entry;
        if !e.provider_tx_id_mutable && !e.external_entry_id.is_empty() {
            identities.insert((0, e.external_entry_id.as_str()), &row.id);
        }
        if let Some(rail) = &e.sbp_trx_id {
            identities.insert((1, rail.as_str()), &row.id);
        }
        identities.insert((2, row.dedup_slot_key.as_str()), &row.id);
    }
    let mut counts = BTreeMap::<String, usize>::new();
    for (index, e) in batch.entries.iter().enumerate() {
        let slot = if let Some(page) = &aligned {
            if !outgoing(e) {
                continue;
            }
            let (fp, seq) = page
                .occurrence(index)
                .ok_or_else(|| invalid("missing poll identity"))?;
            format!("{fp}:{seq}")
        } else {
            // Holds and settlements occupy the same sequence in a full statement.
            let fp = aifina_treasury::dedup::econ_fp_sha256(&scope, e).map_err(invalid)?;
            let next = counts.entry(fp.clone()).or_default();
            let position = *next;
            *next += 1;
            if !outgoing(e) {
                continue;
            }
            format!("{fp}:{position}")
        };
        let key = (!e.provider_tx_id_mutable)
            .then(|| identities.get(&(0, e.external_entry_id.as_str())))
            .flatten()
            .or_else(|| {
                e.sbp_trx_id
                    .as_deref()
                    .and_then(|r| identities.get(&(1, r)))
            })
            .or_else(|| identities.get(&(2, slot.as_str())));
        let tx = key.ok_or_else(|| invalid("missing settled statement identity"))?;
        crate::engines::bank::treasury_shield::reconcile(db, ctx, id, tx.as_str(), e).await?;
    }
    Ok(receipt)
}

/// Project the authenticated organization's transactions using canonical money.
pub(crate) async fn transactions(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<String, ProblemDetails> {
    crate::engines::bank::storage::scope(db, ctx).await?;
    let list = rows::load(db, ctx, "", vec![ctx.org_id.as_str().into()]).await?;
    encode(&list.iter().map(rows::view).collect::<Vec<_>>())
}

/// Guard a book hard close against both stored bank variances in its month.
pub async fn check_close(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: aifina_core::BusinessDate,
) -> Result<(), ProblemDetails> {
    let month = &date.to_string()[..7];
    if !db.rows("SELECT t.id FROM bnk_statement_tx t JOIN treasury_shield_incident i ON i.org_id=t.org_id AND i.statement_tx_id=t.id WHERE t.org_id=$1 AND substr(CAST(t.booking_date AS TEXT),1,7)=$2 AND i.status='OPEN' LIMIT 1",vec![ctx.org_id.as_str().into(),month.into()]).await?.is_empty(){
        return Err(ProblemDetails::from_code("aifina.ledger.period_close_blocked_by_bank_gap","IGK_EXTERNAL_VIOLATION").with_status(409));
    }
    if !db.rows("SELECT id FROM bnk_daily_balance WHERE org_id=$1 AND substr(balance_date,1,7)=$2 AND (movement_variance_minor<>0 OR variance_minor<>0) LIMIT 1",vec![ctx.org_id.as_str().into(),month.into()]).await?.is_empty(){
        return Err(ProblemDetails::from_code("aifina.ledger.period_close_blocked_by_bank_gap","Unreconciled bank balance in closing month").with_status(409));
    }
    Ok(())
}
pub(crate) use draft::categorize;
