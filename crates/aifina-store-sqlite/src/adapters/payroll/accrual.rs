//! Source-scoped, atomic application of the pack's earnings plan on either writer.
use super::adjustment::{Result, bind, conflict, field, invalid, one};
use aifina_core::{
    CurrencyCode, DateRange, PrefixedUlid, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_pack_ru_connector::{
    earnings::accrual::{Accrual, Origin},
    payroll_adjustment::{AdjustmentTransaction, require_slot},
};
use aifina_ports::ports::payroll::{
    HrEmploymentRecord, PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt,
};
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{DualDbSqlTx, TaxStorePort},
};
use serde::Deserialize;
use serde_json::{Value, json};

/// Command key for posting an order-backed average-earnings accrual.
pub const POST: &str = "payroll.average_earnings.post";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Command {
    source_id: PrefixedUlid,
}

/// Posts an order-backed average-earnings calculation through the active payroll writer.
pub async fn order(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    p: &Value,
    now: i64,
) -> Result<String> {
    let org = ctx.org_id.as_str();
    let denied = aifina_pack_ru_connector::tks::approval::forbidden;
    verify_org(&mut repo.data(), ctx).await?;
    if !ctx.read_sensitive
        || !matches!(
            repo.payroll().query(PayrollRepoQuery::LoadEngineMode).await?,
            PayrollRepoAnswer::EngineMode(m) if m == "ZUP_FULL"
        )
    {
        return Err(denied());
    }
    require_slot(repo, org).await?;
    let Command { source_id } = serde_json::from_value(p.clone()).map_err(invalid)?;
    repo.lock_period_close().await?;
    let docs = {
        let mut db = repo.data();
        db.lock(org, source_id.as_str()).await?;
        db.rows("SELECT h.direction_id,h.economic_date,h.currency,h.ext,CAST(h.draft_revision AS TEXT) AS revision
        FROM doc_header h JOIN core_organization o ON o.id=h.org_id AND o.functional_currency=h.currency
        WHERE h.org_id=$1 AND h.id=$2 AND h.doc_type='payroll.earnings.order' AND h.status='POSTED'
        AND ($3='*' OR replace(','||$3||',', ','||h.direction_id||',', '')<>','||$3||',')",
        bind![org,source_id.as_str(),ctx.visible_direction_ids.as_str()]).await?
    };
    let doc = docs.first().ok_or_else(denied)?;
    let facts: Value = serde_json::from_str(&doc["ext"]).map_err(invalid)?;
    let start = doc["economic_date"].parse().map_err(invalid)?;
    let end = field(&facts, "through")?.parse().map_err(invalid)?;
    let period = DateRange::new(start, end).map_err(invalid)?;
    let source_hash = jcs_sha256_hex(&(
        &source_id,
        &doc["direction_id"],
        period,
        &doc["currency"],
        &doc["revision"],
        &facts,
    ))
    .map_err(invalid)?;
    let origin = Origin::Order(serde_json::from_value(facts.clone()).map_err(invalid)?);
    let employment = employee(repo, field(&facts, "employmentId")?, &doc["direction_id"]).await?;
    let s = Accrual {
        source: &source_id,
        employment: &employment,
        period,
        currency: doc["currency"].parse().map_err(invalid)?,
        now,
    };
    post(repo, ctx, s, origin, &source_hash).await
}

async fn employee(
    repo: &mut impl AdjustmentTransaction,
    id: &str,
    dir: &str,
) -> Result<HrEmploymentRecord> {
    let PayrollRepoAnswer::Employment(Some(emp)) = repo
        .payroll()
        .query(PayrollRepoQuery::LoadEmployment(
            PrefixedUlid::parse(id).map_err(invalid)?,
        ))
        .await?
    else {
        return Err(invalid("missing employment"));
    };
    if emp.direction_id.as_str() != dir {
        return Err(aifina_pack_ru_connector::tks::approval::forbidden());
    }
    Ok(emp)
}

pub(super) async fn certificate(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    id: &PrefixedUlid,
    emp: &str,
    dir: &str,
    p: &Value,
    now: i64,
) -> Result<()> {
    let org = ctx.org_id.as_str();
    let currency: CurrencyCode = one(repo
        .data()
        .rows(
            "SELECT functional_currency FROM core_organization WHERE id=$1",
            bind![org],
        )
        .await?)?["functional_currency"]
        .parse()
        .map_err(invalid)?;
    let start = field(p, "absentFrom")?.parse().map_err(invalid)?;
    let end = field(p, "absentThrough")?.parse().map_err(invalid)?;
    let period = DateRange::new(start, end).map_err(invalid)?;
    let employment = employee(repo, emp, dir).await?;
    let s = Accrual {
        source: id,
        employment: &employment,
        period,
        currency,
        now,
    };
    let origin =
        Origin::Certificate(serde_json::from_value(p["benefit"].clone()).map_err(invalid)?);
    let hash = repo.request_hash().to_owned();
    post(repo, ctx, s, origin, &hash).await?;
    Ok(())
}

async fn post(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    s: Accrual<'_>,
    origin: Origin,
    hash: &str,
) -> Result<String> {
    let (org, emp, dir, person, source) = (
        ctx.org_id.as_str(),
        s.employment.id.as_str(),
        s.employment.direction_id.as_str(),
        s.employment.person_id.as_str(),
        s.source.as_str(),
    );
    let mut db = repo.data();
    let old=db.rows("SELECT result_jcs,source_sha256 FROM pay_earnings_posting WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND id=$4",bind![org,emp,dir,source]).await?;
    if let Some(row) = old.first() {
        return if row["source_sha256"] == hash {
            Ok(row["result_jcs"].clone())
        } else {
            Err(conflict("earnings source changed after posting"))
        };
    }
    let date = s.period.start().to_string();
    let month = &date[..7];
    let locks = db
        .rows(
            "SELECT period_id FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU'
        AND period_id=$2 AND lock_status<>'OPEN'",
            bind![org, month],
        )
        .await?;
    if !locks.is_empty() {
        return Err(conflict("posting period is closed"));
    }
    let posting = s.plan(&mut db, ctx, origin).await?;
    drop(db);
    let plan = posting.earnings;
    let digest = hex::encode(plan.pack_digest);
    let mut entries = Vec::new();
    for journal in posting.journals {
        let PayrollRepoReceipt::Entry(id) = repo
            .payroll()
            .mutate(PayrollRepoMutation::PostSensitiveEntry(journal), s.now)
            .await?
        else {
            return Err(invalid("missing sealed earnings entry"));
        };
        entries.push(id);
    }
    let mut register = Vec::new();
    for mut row in plan.rows {
        row.posted_entry_id = Some(
            entries
                .first()
                .ok_or_else(|| invalid("missing gross posting"))?
                .clone(),
        );
        register.push(row.id.clone());
        repo.payroll()
            .mutate(PayrollRepoMutation::InsertPayRegisterRow(row), s.now)
            .await?;
    }
    let mut db = repo.data();
    let mut recovery = None;
    if let Some(leave) = plan.leave {
        recovery = leave.recovery;
        db.execute("INSERT INTO hr_leave_working_year_ledger(org_id,id,employment_id,direction_id,person_id,source_id,year_start,year_end,earned_days_milli,used_days_milli)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",bind![org,PrefixedUlid::generate("lve").map_err(invalid)?.to_string(),emp,dir,person,source,leave.year.0.to_string(),leave.year.1.to_string(),leave.earned_milli,leave.used_milli]).await?;
    }
    if let Some(r) = plan.reserve {
        db.execute("INSERT INTO pay_vacation_reserve_9601_snap(org_id,id,employment_id,direction_id,person_id,source_id,period_month,revision,currency,current_bu_minor,current_nu_minor,target_bu_minor,target_nu_minor,pack_sha256)
            SELECT $1,$2,$3,$4,$5,$6,$7,COALESCE(MAX(revision),0)+1,$8,$9,$10,$11,$12,$13 FROM pay_vacation_reserve_9601_snap WHERE org_id=$1 AND employment_id=$3 AND period_month=$7",
            bind![org,PrefixedUlid::generate("rsv").map_err(invalid)?.to_string(),emp,dir,person,source,month,s.currency.as_str(),r.current_bu_minor.minor,r.current_nu_minor.minor,r.target_bu_minor.minor,r.target_nu_minor.minor,digest.as_str()]).await?;
    }
    let result = canonicalize_jcs_string(&json!({
        "sourceId": s.source, "gross": plan.amounts.1, "daily": plan.amounts.0,
        "entryIds": entries, "registerIds": register, "packSha256": digest,
        "contributionBases": plan.contribution_bases, "recovery": recovery,
    }))
    .map_err(invalid)?;
    db.execute("INSERT INTO pay_earnings_posting(org_id,id,employment_id,direction_id,person_id,source_sha256,result_jcs) VALUES($1,$2,$3,$4,$5,$6,$7)",bind![org,source,emp,dir,person,hash,result.as_str()]).await?;
    Ok(result)
}
