//! Coordinator for PSN (`6%` PVD, `20M -> 15M -> 10M` cross-limit, `ru_patent_registry`),
//! municipal tourist tax, and corporate property verification.

#![forbid(unsafe_code)]

use aifina_core::{ProblemDetails, TaxId};
use serde_json::{Value, json};

use super::{
    RuRegimesDriver, bad_in, ensure_unit_and_open, parse_money, parse_strict, query_table, req_str,
    require_ru_pack, run_pinned,
};
use crate::engines::vat::codec::mk_money;
use crate::engines::vat::sql_repo::Args;

const PSN_SPEC: &str = "T:id:id T:org_id:orgId T:filing_unit_id:filingUnitId T:patent_number:patentNumber T:oktmo:oktmo T:activity_code:activityCode T:valid_from:validFrom T:valid_to:validTo M:potential_annual_income_minor:potentialAnnualIncome M:calculated_patent_tax_minor:calculatedPatentTax T:pay_1_due_on:pay1DueOn M:pay_1_minor:pay1 t:pay_2_due_on:pay2DueOn M:pay_2_minor:pay2 M:insurance_reduction_1112021_minor:insuranceReduction1112021 T:status:status I:updated_at_ms:updatedAtMs";

pub(crate) async fn handle_psn_evaluate<D: RuRegimesDriver>(
    drv: &mut D,
    raw: &str,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let mut batch = parse_strict(raw)?;
    let fu = TaxId::parse(req_str(&batch, "filing_unit_id")?).map_err(bad_in)?;
    let (num, oktmo, act) = (
        req_str(&batch, "patent_number")?.to_owned(),
        req_str(&batch, "oktmo")?.to_owned(),
        req_str(&batch, "activity_code")?.to_owned(),
    );
    let (vf, vt) = (
        req_str(&batch, "valid_from")?.to_owned(),
        req_str(&batch, "valid_to")?.to_owned(),
    );
    let year = batch["tax_year"]
        .as_i64()
        .ok_or_else(|| bad_in("tax_year"))?;
    ensure_unit_and_open(drv, &fu, batch.get("period").and_then(Value::as_str)).await?;
    if num.trim().is_empty() || oktmo.trim().is_empty() || act.trim().is_empty() {
        return Err(bad_in("patent_number/oktmo/activity_code required"));
    }
    let pack = require_ru_pack(drv).await?;
    let ds = run_pinned(drv, &pack, "RU_PSN_CROSS_LIMIT", &mut batch, now).await?;
    let meta: Value = serde_json::from_str(req_str(
        ds.first().ok_or_else(|| bad_in("PSN delta"))?,
        "metadata",
    )?)
    .map_err(bad_in)?;
    let (pvd, calc, p1, p2, ins) = (
        parse_money(&batch, "potential_annual_income")?,
        parse_money(&meta, "calculated_patent_tax")?,
        parse_money(&meta, "pay_1")?,
        parse_money(&meta, "pay_2")?,
        parse_money(&meta, "insurance_reduction")?,
    );
    let (p1_d, p2_d, st, ccy) = (
        req_str(&meta, "pay_1_due_on")?,
        meta["pay_2_due_on"].as_str(),
        req_str(&meta, "status")?,
        req_str(&batch["potential_annual_income"], "currency")?,
    );

    let ex = drv
        .fetch_all(
            "SELECT id FROM ru_patent_registry WHERE org_id=$1 AND patent_number=$2",
            Args::default().ts(&[drv.org_id().as_str(), &num]).0,
        )
        .await?;
    let pid = match ex.first() {
        Some(r) => r.s("id")?,
        None => TaxId::generate().as_str().to_owned(),
    };
    let ks = [
        &pid[..],
        drv.org_id().as_str(),
        fu.as_str(),
        &num,
        &oktmo,
        &act,
        &vf,
        &vt,
        ccy,
    ];
    let args = Args::default()
        .ts(&ks)
        .is(&[pvd, calc])
        .t(p1_d)
        .i(p1)
        .ots(p2_d)
        .is(&[p2, ins])
        .t(st)
        .i(now)
        .0;
    drv.exec(
        "INSERT INTO ru_patent_registry (id,org_id,filing_unit_id,patent_number,oktmo,activity_code,valid_from,valid_to,currency_code,potential_annual_income_minor,calculated_patent_tax_minor,pay_1_due_on,pay_1_minor,pay_2_due_on,pay_2_minor,insurance_reduction_1112021_minor,status,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18) ON CONFLICT (org_id,patent_number) DO UPDATE SET oktmo=excluded.oktmo,activity_code=excluded.activity_code,valid_from=excluded.valid_from,valid_to=excluded.valid_to,potential_annual_income_minor=excluded.potential_annual_income_minor,calculated_patent_tax_minor=excluded.calculated_patent_tax_minor,pay_1_due_on=excluded.pay_1_due_on,pay_1_minor=excluded.pay_1_minor,pay_2_due_on=excluded.pay_2_due_on,pay_2_minor=excluded.pay_2_minor,insurance_reduction_1112021_minor=excluded.insurance_reduction_1112021_minor,status=excluded.status,updated_at_ms=excluded.updated_at_ms",
        args,
    ).await?;
    if st == "LOST_RIGHT_RETRO_USN" {
        let pfx = format!("{year:04}-%");
        drv.exec("UPDATE ru_patent_registry SET status='LOST_RIGHT_RETRO_USN',updated_at_ms=$4 WHERE org_id=$1 AND filing_unit_id=$2 AND valid_from LIKE $3 AND status='ACTIVE'", Args::default().ts(&[drv.org_id().as_str(), fu.as_str(), &pfx]).i(now).0).await?;
    }
    Ok(
        json!({ "aggregateId": pid, "patentId": pid, "patentNumber": num, "status": st, "calculatedPatentTax": mk_money(calc, ccy)?, "pay1": mk_money(p1, ccy)?, "pay1DueOn": p1_d, "pay2": mk_money(p2, ccy)?, "pay2DueOn": p2_d, "reclassifiedPatentIncome": meta["reclassified_patent_income"], "creditPaidPatent": meta["credit_paid_patent"] }),
    )
}

pub(crate) async fn query_patent_registry<D: RuRegimesDriver>(
    drv: &mut D,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let sql = "SELECT p.id,p.org_id,p.filing_unit_id,p.patent_number,p.oktmo,p.activity_code,p.valid_from,p.valid_to,p.currency_code,p.potential_annual_income_minor,p.calculated_patent_tax_minor,p.pay_1_due_on,p.pay_1_minor,p.pay_2_due_on,p.pay_2_minor,p.insurance_reduction_1112021_minor,p.status,p.updated_at_ms FROM ru_patent_registry p JOIN tax_filing_unit fu ON fu.org_id=p.org_id AND fu.id=p.filing_unit_id WHERE p.org_id=$1 AND fu.tenant_id=$2 AND ($3::text IS NULL OR p.filing_unit_id=$3) AND ($4::text IS NULL OR p.status=$4) ORDER BY p.valid_from ASC, p.id ASC";
    query_table(drv, sql, f, ["filingUnitId", "status", "patents"], PSN_SPEC).await
}
