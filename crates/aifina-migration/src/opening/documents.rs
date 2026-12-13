use super::*;
use crate::parallel_run::delta_sync::{DeltaAction, PostedVersion, delta_sync};
use aifina_core::jcs_sha256_hex;
use aifina_ledger::application::red_storno_service::ReverseCommand;
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    debit: String,
    credit: String,
    amount: Money,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Revision {
    run_id: PrefixedUlid,
    document_id: PrefixedUlid,
    date: BusinessDate,
    entry: Option<Entry>,
}
pub(super) async fn sync<S: OpeningStore>(
    db: &mut S,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let r: Revision = serde_json::from_str(raw).map_err(invalid)?;
    let run = load(db, ctx, &r.run_id).await?;
    if !matches!(run["status"].as_str(), "RECONCILED" | "PARALLEL_RUN")
        || r.date.to_string() < run["cutoff_date"]
    {
        return Err(conflict(
            "parallel run requires a reconciled opening and a date on or after cutover",
        ));
    }
    let donor = &run["donor_id"];
    db.lock(ctx.org_id.as_str(), &format!("{}-{}", donor, r.document_id))
        .await?;
    let scope = vec![
        ctx.tenant_id.as_str().into(),
        ctx.org_id.as_str().into(),
        donor.as_str().into(),
        r.document_id.as_str().into(),
    ];
    let active=db.rows(&format!("SELECT id,posted_entry_id,{} AS hash FROM imp_doc_sync_state WHERE tenant_id=$1 AND org_id=$2 AND donor_id=$3 AND source_doc_id=$4 AND is_active",S::HASH),scope.clone()).await?.pop();
    let hash = r
        .entry
        .as_ref()
        .map(|e| {
            jcs_sha256_hex(&(r.date, e))
                .map_err(failure)
                .and_then(|s| hex::decode(s).map_err(failure))
        })
        .transpose()?;
    let bytes = hash
        .map(|h| <[u8; 32]>::try_from(h).map_err(|_| failure("invalid digest length")))
        .transpose()?;
    // SQL compares binary digests in their native column type on both engines.
    if let Some(h) = bytes {
        let mut args = scope.clone();
        args.push(Param::Bytes(h.to_vec()));
        if let Some(row)=db.rows("SELECT id FROM imp_doc_sync_state WHERE tenant_id=$1 AND org_id=$2 AND donor_id=$3 AND source_doc_id=$4 AND version_hash_sha256=$5",args).await?.pop(){
            if active.as_ref().is_some_and(|a|a["id"]==row["id"]){return receipt(&r.run_id)}
            return Err(conflict("superseded document version"));
        }
    }
    let current = if let Some(row) = &active {
        let old = hex::decode(&row["hash"]).map_err(failure)?;
        Some(PostedVersion {
            entry: JournalEntryId::parse(&row["posted_entry_id"]).map_err(failure)?,
            version_hash_sha256: old
                .try_into()
                .map_err(|_| failure("invalid previous digest"))?,
        })
    } else {
        None
    };
    for action in delta_sync(current.as_ref(), bytes) {
        match action {
            DeltaAction::Reverse { entry, mode } => {
                let cmd = ReverseCommand {
                    entry_id: entry.clone(),
                    occurred_on: r.date,
                    reason: "Donor document revision".into(),
                    mode: Some(mode),
                    partial: None,
                    tax_period_nu: None,
                    vat_period: None,
                    vat_sheet_kind: None,
                };
                db.journal(
                    ctx,
                    "ledger.red_storno",
                    canonicalize_jcs_string(&cmd).map_err(failure)?,
                    &format!("reverse-{entry}"),
                    now,
                )
                .await?;
                db.execute("UPDATE imp_doc_sync_state SET is_active=FALSE WHERE tenant_id=$1 AND org_id=$2 AND donor_id=$3 AND source_doc_id=$4 AND is_active",scope.clone()).await?;
            }
            DeltaAction::Post(h) => {
                let e = r
                    .entry
                    .as_ref()
                    .ok_or_else(|| invalid("missing incoming posting"))?;
                if e.amount.minor <= 0
                    || e.debit == e.credit
                    || e.amount.currency.as_str() != run["base_currency"]
                {
                    return Err(invalid("invalid donor document amount or accounts"));
                }
                let group =
                    balances::document_group(db, ctx, r.date, &e.debit, &e.credit, e.amount)
                        .await?;
                let id = db
                    .journal(
                        ctx,
                        "ledger.post_manual_memo",
                        canonicalize_jcs_string(&group).map_err(failure)?,
                        &format!("{}-{}-{}", r.run_id, r.document_id, hex::encode(h)),
                        now,
                    )
                    .await?;
                let mut args = scope.clone();
                args.extend([
                    new_id("ver")?,
                    r.run_id.as_str().into(),
                    Param::Bytes(h.to_vec()),
                    id.as_str().into(),
                ]);
                db.execute("INSERT INTO imp_doc_sync_state(tenant_id,org_id,donor_id,source_doc_id,id,run_id,version_hash_sha256,posted_entry_id,is_active) VALUES($1,$2,$3,$4,$5,$6,$7,$8,TRUE)",args).await?;
            }
        }
    }
    if run["status"] == "RECONCILED" {
        db.execute("UPDATE imp_migration_run SET status='PARALLEL_RUN' WHERE tenant_id=$1 AND org_id=$2 AND id=$3 AND status='RECONCILED'",scoped(ctx,&r.run_id)).await?;
    }
    receipt(&r.run_id)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Diff {
    run_id: PrefixedUlid,
    document_id: PrefixedUlid,
    expected: Money,
}
pub(super) async fn diff(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<serde_json::Value, ProblemDetails> {
    let d: Diff = serde_json::from_str(raw).map_err(invalid)?;
    let run = load(db, ctx, &d.run_id).await?;
    if d.expected.currency.as_str() != run["base_currency"] {
        return Err(invalid("comparison currency mismatch"));
    }
    let rows=db.rows("SELECT CAST(l.base_amount_minor AS TEXT) AS amount FROM imp_doc_sync_state v JOIN fin_journal_entry e ON e.org_id=v.org_id AND (e.id=v.posted_entry_id OR e.reversal_of_id=v.posted_entry_id) JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id WHERE v.tenant_id=$1 AND v.org_id=$2 AND v.donor_id=$3 AND v.source_doc_id=$4 AND l.side='debit' AND l.book_code='RSBU'",vec![ctx.tenant_id.as_str().into(),ctx.org_id.as_str().into(),run["donor_id"].clone().into(),d.document_id.as_str().into()]).await?;
    let actual = rows
        .iter()
        .try_fold(0i128, |sum, r| {
            r["amount"].parse::<i64>().map(|n| sum + i128::from(n))
        })
        .map_err(failure)?;
    let as_money = |n: i128| {
        Money::new(i64::try_from(n).map_err(invalid)?, d.expected.currency).map_err(invalid)
    };
    Ok(
        serde_json::json!({"turnover":as_money(actual)?,"difference":as_money(actual-i128::from(d.expected.minor))?}),
    )
}
