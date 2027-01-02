//! Transactional cutover of a reviewed donor batch and subsequent document revisions.
mod balances;
pub use balances::group;
mod certificate;
mod documents;
mod enterprise_export;
mod registers;
use crate::ingest::staging::authorize;
use aifina_core::{
    ActorKind, BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, ProblemDetails,
    TenantCtx, canonicalize_jcs_string,
};
use aifina_ports::{ExternalRetentionKeyringPort, QueryPage};
use aifina_tax::{
    adapters::{dispatch::verify_org, storage::failure},
    ports::{Param, TaxStorePort},
};
pub use certificate::Certificate;
use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Managed form shared by both migration wizard slots.
pub const WIZARD: &str = include_str!("opening/wizard.json");
/// Record the human accounting decision.
pub const CONFIRM: &str = "migration.confirm_mapping";
/// Apply a confirmed opening.
pub const OPEN: &str = "migration.post_opening";
/// Apply one donor document revision.
pub const SYNC: &str = "migration.sync_document";
/// Read the opening reconciliation and artifact references.
pub const REPORT: &str = "migration.reconciliation";
/// Compare signed posted turnover against the donor.
pub const DIFF: &str = "migration.document_diff";
/// Whether the key names a cutover command.
pub fn command(key: &str) -> bool {
    matches!(key, CONFIRM | OPEN | SYNC)
}
/// Whether the key names a cutover query.
pub fn view(key: &str) -> bool {
    matches!(key, REPORT | DIFF)
}

/// Ledger commands executed on the host's existing migration/receipt transaction.
pub trait OpeningStore: TaxStorePort {
    /// Dialect expression projecting a version digest as hexadecimal text.
    const HASH: &'static str;
    /// Dispatch a journal operation on the current transaction.
    fn journal(
        &mut self,
        ctx: &TenantCtx,
        key: &str,
        payload: String,
        idempotency: &str,
        now: i64,
    ) -> impl Future<Output = Result<JournalEntryId, ProblemDetails>> + Send;
}

/// Extract the sealed identity from the journal command receipt.
pub fn posted_entry(result: Option<String>) -> Result<JournalEntryId, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Posted {
        entry_id: JournalEntryId,
    }
    let raw = result.ok_or_else(|| failure("missing migration ledger receipt"))?;
    serde_json::from_str::<Posted>(&raw)
        .map(|p| p.entry_id)
        .map_err(failure)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Package {
    run_id: PrefixedUlid,
    donor_id: PrefixedUlid,
    batch_id: PrefixedUlid,
    cutoff_date: BusinessDate,
    currency: CurrencyCode,
    mappings: BTreeMap<String, Mapping>,
    seeds: BTreeMap<String, Vec<Seed>>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Mapping {
    target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    historic_fx: Option<HistoricFx>,
    source_class: crate::mapper::ai_coa_mapper::EconomicClass,
    target_class: crate::mapper::ai_coa_mapper::EconomicClass,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoricFx {
    closing: [Money; 2],
    quote: aifina_ledger::domain::fx::ExchangeQuote,
    rounding: aifina_core::RoundingMode,
}
impl HistoricFx {
    fn verify(
        &self,
        control: [Money; 2],
        currency: CurrencyCode,
        date: BusinessDate,
    ) -> Result<(), ProblemDetails> {
        use aifina_ledger::domain::fx::FxRateResolver;
        let q = &self.quote;
        if q.currency_to != currency
            || q.currency_from == currency
            || q.rate_date > date
            || q.e_fx != q.currency_from.try_scale().map_err(invalid)?.decimals()
            || q.e_func != currency.try_scale().map_err(invalid)?.decimals()
            || q.source.trim().is_empty()
            || q.rate_ref.trim().is_empty()
        {
            return Err(invalid("invalid historical exchange quote"));
        }
        for (foreign, base) in self.closing.into_iter().zip(control) {
            if FxRateResolver::convert_money_to_base(foreign, q, self.rounding)? != base {
                return Err(invalid("historical valuation differs from control"));
            }
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Seed {
    detail: registers::Detail,
    row_id: PrefixedUlid,
    account: String,
    debit: Money,
    credit: Money,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selector {
    run_id: PrefixedUlid,
}
type Row = BTreeMap<String, String>;
fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.migration.invalid_import", e.to_string()).with_status(422)
}
fn conflict(e: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.migration.run_conflict", e).with_status(409)
}
fn scoped(ctx: &TenantCtx, id: &PrefixedUlid) -> Vec<Param> {
    vec![
        ctx.tenant_id.as_str().into(),
        ctx.org_id.as_str().into(),
        id.as_str().into(),
    ]
}
fn new_id(prefix: &str) -> Result<Param, ProblemDetails> {
    Ok(PrefixedUlid::generate(prefix)
        .map_err(failure)?
        .to_string()
        .into())
}
async fn load(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &PrefixedUlid,
) -> Result<Row, ProblemDetails> {
    db.rows("SELECT id,donor_id,batch_id,cutoff_date,base_currency,status,COALESCE(confirmation_digest,'') AS confirmation_digest,COALESCE(reviewer_id,'') AS reviewer_id,COALESCE(report_jcs,'{}') AS report_jcs FROM imp_migration_run WHERE tenant_id=$1 AND org_id=$2 AND id=$3",scoped(ctx,id)).await?.pop().ok_or_else(|| ProblemDetails::from_code("aifina.migration.unknown_run","Unknown migration run").with_status(404))
}
fn approval(
    keys: &dyn ExternalRetentionKeyringPort,
    ctx: &TenantCtx,
    reviewer: &str,
    p: &Package,
) -> Result<String, ProblemDetails> {
    let key = keys
        .get_or_create_bucket_key(&format!(
            "migration-approval:{}:{}",
            ctx.tenant_id, ctx.org_id
        ))
        .map_err(failure)?;
    let bytes = aifina_core::canonicalize_jcs_bytes(&(&ctx.tenant_id, &ctx.org_id, reviewer, p))
        .map_err(failure)?;
    Ok(hex::encode(
        SigningKey::from_bytes(&key).sign(&bytes).to_bytes(),
    ))
}
/// Enforce full organization scope before receipt lookup.
pub fn admit(ctx: &TenantCtx, key: &str, local: bool) -> Result<(), ProblemDetails> {
    authorize(ctx, local)?;
    if key == CONFIRM && ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Human mapping review required",
        )
        .with_status(403));
    }
    Ok(())
}
/// A successful opening becomes visible only after both certificate references are bound.
pub enum Outcome {
    /// Completed command result in canonical JSON.
    Receipt(String),
    /// Evidence awaiting custody before transaction commit.
    Certificate(Certificate),
}

/// Execute an admitted command inside the receipt transaction.
pub async fn write(
    db: &mut impl OpeningStore,
    keys: &dyn ExternalRetentionKeyringPort,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<Outcome, ProblemDetails> {
    verify_org(db, ctx).await?;
    if key == CONFIRM {
        let p: Package = serde_json::from_str(raw).map_err(invalid)?;
        let signed = approval(keys, ctx, ctx.actor_id.as_str(), &p)?;
        let mut args = scoped(ctx, &p.run_id);
        args.extend([
            p.donor_id.as_str().into(),
            p.batch_id.as_str().into(),
            p.cutoff_date.to_string().into(),
            p.currency.as_str().into(),
            signed.into(),
            ctx.actor_id.as_str().into(),
            canonicalize_jcs_string(&p).map_err(invalid)?.into(),
        ]);
        let inserted=db.execute("INSERT INTO imp_migration_run(tenant_id,org_id,id,donor_id,batch_id,cutoff_date,base_currency,status,confirmation_digest,reviewer_id,report_jcs) SELECT $1,$2,$3,$4,$5,$6,$7,'MAPPED',$8,$9,$10 FROM imp_batch b JOIN core_organization o ON o.id=b.org_id WHERE b.org_id=$2 AND b.id=$5 AND b.status='STAGED' AND o.functional_currency=$7",args).await?;
        if inserted != 1 {
            return Err(invalid("staged batch and organization currency required"));
        }
        return Ok(Outcome::Receipt(receipt(&p.run_id)?));
    }
    if key == SYNC {
        return documents::sync(db, ctx, raw, now)
            .await
            .map(Outcome::Receipt);
    }
    let Selector { run_id } = serde_json::from_str(raw).map_err(invalid)?;
    db.lock(ctx.org_id.as_str(), run_id.as_str()).await?;
    let run = load(db, ctx, &run_id).await?;
    if run["status"] != "MAPPED" {
        return Err(conflict("opening already posted"));
    }
    let p: Package = serde_json::from_str(&run["report_jcs"]).map_err(invalid)?;
    if p.run_id != run_id
        || approval(keys, ctx, &run["reviewer_id"], &p)? != run["confirmation_digest"]
    {
        return Err(conflict("invalid confirmation package"));
    }
    balances::post(db, ctx, &p, &run["reviewer_id"], now)
        .await
        .map(Outcome::Certificate)
}
fn receipt(run: &PrefixedUlid) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(&serde_json::json!({"aggregateId":run})).map_err(failure)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchPage {
    batch_id: PrefixedUlid,
    after: Option<PrefixedUlid>,
}
/// Read the persisted result in the current scoped snapshot.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let data = if key == DIFF {
        documents::diff(db, ctx, raw).await?
    } else if let Ok(export) = serde_json::from_str::<enterprise_export::Quarter>(raw) {
        enterprise_export::project(db, ctx, export).await?
    } else if let Ok(page) = serde_json::from_str::<BatchPage>(raw) {
        let after = page.after.as_ref().map_or("", PrefixedUlid::as_str);
        let rows=db.rows("SELECT id,raw FROM imp_row WHERE org_id=$1 AND batch_id=$2 AND id>$3 AND NOT is_sensitive ORDER BY id LIMIT 500",vec![ctx.org_id.as_str().into(),page.batch_id.as_str().into(),after.into()]).await?;
        let next = rows
            .last()
            .filter(|_| rows.len() == 500)
            .and_then(|r| r.get("id"));
        serde_json::json!({"batchId":page.batch_id,"rows":rows,"after":next})
    } else {
        let Selector { run_id } = serde_json::from_str(raw).map_err(invalid)?;
        let run = load(db, ctx, &run_id).await?;
        serde_json::json!({"status":run["status"],"result":serde_json::from_str::<serde_json::Value>(&run["report_jcs"]).map_err(failure)?})
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
