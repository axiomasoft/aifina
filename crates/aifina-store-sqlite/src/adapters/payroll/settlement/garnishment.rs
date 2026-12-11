//! Shared Dual-DB FSSP 229-ФЗ garnishment order registration, revocation, and per-tranche application.

use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, TenantCtx, canonicalize_jcs_string,
};
use aifina_pack_ru_connector::{
    payroll_adjustment::AdjustmentTransaction, payroll_settlement::TrancheGarnishment,
};
use aifina_ports::ports::payroll::{
    PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery, SensitivePayrollPosting,
};
use aifina_tax::ports::{DualDbSqlTx, Param, TaxStorePort};
use serde_json::{Value, json};

use super::super::adjustment::{Result, amount, bind, conflict, field, invalid, one};
use super::{
    GARNISH_REGISTER, GARNISH_REVOKE, admit_full_mode, denied, dir_visible, latest_policy,
    load_active_pack, org_currency,
};

pub(super) async fn register(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    p: &Value,
    now: i64,
) -> Result<(String, bool)> {
    let org = ctx.org_id.as_str();
    admit_full_mode(repo, ctx, GARNISH_REGISTER, false).await?;
    let (person, dir, recipient) = (
        PrefixedUlid::parse(field(p, "personId")?).map_err(invalid)?,
        PrefixedUlid::parse(field(p, "directionId")?).map_err(invalid)?,
        PrefixedUlid::parse(field(p, "recipientPartyId")?).map_err(invalid)?,
    );
    if !dir_visible(ctx, dir.as_str()) {
        return Err(denied());
    }
    let (writ, basis, claim) = (
        field(p, "writNumber")?.trim(),
        field(p, "basisRef")?.trim(),
        field(p, "claimKind")?,
    );
    if writ.is_empty() || basis.is_empty() {
        return Err(invalid("empty writNumber or basisRef"));
    }
    let (share_bps, fixed_pm) = (
        p.get("shareBps").and_then(Value::as_i64),
        p.get("fixedPmMultipleNano").and_then(Value::as_i64),
    );
    if share_bps.is_some() == fixed_pm.is_some()
        || share_bps.is_some_and(|s| !(1..=7000).contains(&s))
        || fixed_pm.is_some_and(|f| f <= 0)
    {
        return Err(invalid("invalid shareBps / fixedPmMultipleNano"));
    }
    let preserve_pm = p
        .get("preserveSubsistencePm")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut db = repo.data();
    db.lock(org, person.as_str()).await?;
    let ccy = org_currency(&mut db, org).await?;
    let (pack, _) = load_active_pack(&mut db, ctx, now, "payroll_garnishment_claims").await?;
    let queue: i64 = pack
        .catalog_attrs
        .get("payroll_garnishment_claims")
        .and_then(|g| g.get(claim))
        .and_then(|r| r.get("queue"))
        .ok_or_else(|| invalid("unknown claimKind"))?
        .parse()
        .map_err(invalid)?;
    if !(1..=4).contains(&queue)
        || p.get("priorityQueue")
            .and_then(Value::as_i64)
            .is_some_and(|q| q != queue)
        || (queue == 1 && preserve_pm)
    {
        return Err(invalid("invalid priorityQueue or preserveSubsistencePm"));
    }
    let initial: Option<Money> = p
        .get("initialDebt")
        .filter(|v| !v.is_null())
        .map(|v| serde_json::from_value(v.clone()).map_err(invalid))
        .transpose()?;
    if initial.is_some_and(|m| m.currency != ccy || m.minor <= 0) {
        return Err(invalid("invalid initialDebt"));
    }
    let oid = match p.get("orderId").and_then(Value::as_str) {
        Some(s) => PrefixedUlid::parse(s).map_err(invalid)?,
        None => PrefixedUlid::generate("grn").map_err(invalid)?,
    };
    let debt = initial.map_or(-1, |m| m.minor);
    db.execute(
        "INSERT INTO pay_garnishment_order (org_id,id,person_id,direction_id,writ_number,basis_ref,recipient_party_id,\
         claim_kind,priority_queue,preserve_subsistence_pm,share_bps,fixed_pm_multiple_nano,currency,\
         initial_debt_minor,remaining_debt_minor,status,created_at,updated_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULLIF($11,-1),NULLIF($12,-1),$13,NULLIF($14,-1),NULLIF($15,-1),'ACTIVE',$16,$16)",
        vec![Param::from(org), Param::from(oid.as_str()), Param::from(person.as_str()), Param::from(dir.as_str()),
             Param::from(writ), Param::from(basis), Param::from(recipient.as_str()), Param::from(claim), Param::from(queue),
             Param::Bool(preserve_pm), Param::from(share_bps.unwrap_or(-1)), Param::from(fixed_pm.unwrap_or(-1)),
             Param::from(ccy.as_str()), Param::from(debt), Param::from(debt), Param::from(now)],
    ).await?;
    Ok((canonicalize_jcs_string(&json!({
        "orderId": oid, "personId": person, "writNumber": writ, "priorityQueue": queue, "status": "ACTIVE", "remainingDebt": initial,
    })).map_err(invalid)?, true))
}

pub(super) async fn revoke(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    p: &Value,
    now: i64,
) -> Result<(String, bool)> {
    let org = ctx.org_id.as_str();
    admit_full_mode(repo, ctx, GARNISH_REVOKE, false).await?;
    let oid = PrefixedUlid::parse(field(p, "orderId")?).map_err(invalid)?;
    let mut db = repo.data();
    let row = one(db.rows("SELECT person_id, direction_id FROM pay_garnishment_order WHERE org_id=$1 AND id=$2 AND is_sensitive", bind![org, oid.as_str()]).await?)?;
    if !dir_visible(ctx, &row["direction_id"]) {
        return Err(denied());
    }
    db.lock(org, &row["person_id"]).await?;
    if db.execute("UPDATE pay_garnishment_order SET status='REVOKED', updated_at=$3 WHERE org_id=$1 AND id=$2 AND is_sensitive AND status='ACTIVE'",
                  bind![org, oid.as_str(), now]).await? != 1 {
        return Err(conflict("garnishment order is not active"));
    }
    Ok((
        canonicalize_jcs_string(&json!({"orderId": oid, "status": "REVOKED"})).map_err(invalid)?,
        true,
    ))
}

/// Applies FSSP 229-ФЗ garnishments inside the same locked `payroll.tranche.post` TX (or reattaches on replay).
pub async fn apply_tranche_garnishment(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    p: &Value,
    base_result: String,
    is_new: bool,
    now: i64,
) -> Result<String> {
    let org = ctx.org_id.as_str();
    let receipt: Value = serde_json::from_str(&base_result).map_err(invalid)?;
    let payout_id = PrefixedUlid::parse(field(&receipt, "payoutId")?).map_err(invalid)?;
    if !is_new {
        return attach_saved(repo, org, &payout_id, receipt).await;
    }
    let emp_id = PrefixedUlid::parse(field(p, "employmentId")?).map_err(invalid)?;
    let PayrollRepoAnswer::Employment(Some(emp)) = repo
        .payroll()
        .query(PayrollRepoQuery::LoadEmployment(emp_id))
        .await?
    else {
        return Err(denied());
    };
    let explicit_code = p.get("incomeCode").and_then(Value::as_str);
    let has_orders = !repo.data().rows("SELECT id FROM pay_garnishment_order WHERE org_id=$1 AND person_id=$2 AND is_sensitive AND status='ACTIVE' LIMIT 1",
        bind![org, emp.person_id.as_str()]).await?.is_empty();
    if !has_orders && explicit_code.is_none() {
        return Ok(base_result);
    }
    let (net_ev, prior_ev): (Money, Money) = (
        serde_json::from_value(receipt["net"].clone()).map_err(invalid)?,
        serde_json::from_value(receipt["offset"].clone()).map_err(invalid)?,
    );
    let cash_date = BusinessDate::parse(field(&receipt, "cashDate")?).map_err(invalid)?;
    let digest = field(&receipt, "packSha256")?.to_owned();
    let ccy = net_ev.currency;
    let date_s = cash_date.to_string();
    let month_str = &date_s[..7];
    let month_start = format!("{month_str}-01");
    let month_end = BusinessDate::parse(&month_start)
        .map_err(invalid)?
        .inner()
        .last_of_month()
        .to_string();
    let host = repo.pack_host();
    let (plan, policy) = {
        let mut db = repo.data();
        let mtd_row = one(db.rows(
            "SELECT CAST(COALESCE(SUM(t.net_minor), 0) AS TEXT) AS net_mtd FROM hr_pay_period_tranche t \
             JOIN hr_employment e ON e.org_id=t.org_id AND e.id=t.employment_id \
             WHERE t.org_id=$1 AND e.person_id=$2 AND t.currency=$3 AND t.cash_date>=$4 AND t.cash_date<=$5",
            bind![org, emp.person_id.as_str(), ccy.as_str(), month_start, month_end],
        ).await?)?;
        let net_mtd = Money::new(amount(&mtd_row, "net_mtd")?, ccy).map_err(invalid)?;
        let policy = latest_policy(&mut db, org, cash_date, now).await?;
        let reg_pm: Option<Money> = policy["payrollGarnishment"]
            .get("regionalPm")
            .filter(|v| !v.is_null())
            .map(|v| serde_json::from_value(v.clone()).map_err(invalid))
            .transpose()?;
        let req = TrancheGarnishment {
            ctx,
            subject: (&payout_id, &emp.person_id),
            meta: (
                cash_date,
                explicit_code.unwrap_or("1"),
                reg_pm,
                &digest,
                now,
            ),
            amounts: (net_ev, net_mtd, prior_ev),
        };
        (req.plan(&mut db, &host).await?, policy)
    };
    {
        let mut db = repo.data();
        for (idx, o) in plan.orders.iter().enumerate() {
            let carry = if idx == 0 {
                plan.summary.overpayment.minor
            } else {
                0
            };
            db.execute(
                "INSERT INTO pay_fssp_withholding_log (org_id,id,person_id,direction_id,garnishment_order_id,tranche_id,\
                 calendar_month,income_code,currency,withheld_minor,over_withheld_carry_minor,pack_sha256,basis_ref,created_at) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
                bind![org, PrefixedUlid::generate("fsp").map_err(invalid)?.to_string(), emp.person_id.as_str(),
                      emp.direction_id.as_str(), o.order_id.as_str(), payout_id.as_str(), month_str,
                      plan.summary.field_20.as_str(), ccy.as_str(), o.withheld.minor, carry, digest.as_str(), o.basis_ref.as_str(), now],
            ).await?;
            if let Some(rem) = o.remaining_debt_after {
                db.execute(
                    "UPDATE pay_garnishment_order SET remaining_debt_minor=$3, status=CASE WHEN $4 THEN 'COMPLETED' ELSE status END, updated_at=$5 \
                     WHERE org_id=$1 AND id=$2 AND is_sensitive AND status='ACTIVE'",
                    vec![Param::from(org), Param::from(o.order_id.as_str()), Param::from(rem.minor), Param::Bool(o.completed), Param::from(now)],
                ).await?;
            }
        }
        db.execute(
            "INSERT INTO pay_bank_salary_registry (org_id,id,person_id,direction_id,tranche_id,income_code_20,currency,\
             payable_minor,withheld_minor,field_24_vzs,pack_sha256,created_at,updated_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,NULLIF($10,''),$11,$12,$12)",
            bind![org, PrefixedUlid::generate("bsr").map_err(invalid)?.to_string(), emp.person_id.as_str(),
                  emp.direction_id.as_str(), payout_id.as_str(), plan.summary.field_20.as_str(), ccy.as_str(),
                  plan.summary.payable.minor, plan.summary.total_withheld.minor, plan.summary.field_24.as_deref().unwrap_or(""),
                  digest.as_str(), now],
        ).await?;
    }
    if plan.summary.total_withheld.minor > 0 {
        let payable = field(&policy["payrollAccounts"]["RSBU"]["payable"], "code")?.to_owned();
        let posting = SensitivePayrollPosting {
            occurred_on: cash_date,
            currency: ccy,
            debit_account_code: payable,
            credit_account_code: plan.gl_account,
            amount_minor: plan.summary.total_withheld.minor,
            direction_id: Some(emp.direction_id),
            article_id: None,
            party_id: None,
            contract_id: None,
            description: format!("FSSP garnishment {payout_id}"),
        };
        repo.payroll()
            .mutate(PayrollRepoMutation::PostSensitiveEntry(posting), now)
            .await?;
    }
    attach_saved(repo, org, &payout_id, receipt).await
}

async fn attach_saved(
    repo: &mut impl AdjustmentTransaction,
    org: &str,
    payout_id: &PrefixedUlid,
    mut receipt: Value,
) -> Result<String> {
    let mut db = repo.data();
    let reg = db.rows(
        "SELECT income_code_20, currency, CAST(payable_minor AS TEXT) AS pay, CAST(withheld_minor AS TEXT) AS wh, \
         COALESCE(field_24_vzs, '') AS f24 FROM pay_bank_salary_registry WHERE org_id=$1 AND tranche_id=$2 AND is_sensitive ORDER BY income_code_20",
        bind![org, payout_id.as_str()],
    ).await?;
    let Some(r) = reg.first() else {
        return canonicalize_jcs_string(&receipt).map_err(invalid);
    };
    let ccy: CurrencyCode = r["currency"].parse().map_err(invalid)?;
    let logs = db.rows(
        "SELECT garnishment_order_id, CAST(withheld_minor AS TEXT) AS wh, CAST(over_withheld_carry_minor AS TEXT) AS carry, basis_ref \
         FROM pay_fssp_withholding_log WHERE org_id=$1 AND tranche_id=$2 AND is_sensitive ORDER BY garnishment_order_id",
        bind![org, payout_id.as_str()],
    ).await?;
    let orders: Vec<Value> = logs.iter().map(|l| Ok(json!({
        "orderId": l["garnishment_order_id"], "withheld": Money::new(amount(l, "wh")?, ccy).map_err(invalid)?,
        "overWithheldCarry": Money::new(amount(l, "carry")?, ccy).map_err(invalid)?, "basisRef": l["basis_ref"],
    }))).collect::<Result<_>>()?;
    receipt["garnishment"] = json!({
        "field20": r["income_code_20"], "field24": (!r["f24"].is_empty()).then(|| r["f24"].clone()),
        "totalWithheld": Money::new(amount(r, "wh")?, ccy).map_err(invalid)?,
        "payable": Money::new(amount(r, "pay")?, ccy).map_err(invalid)?, "orders": orders,
    });
    canonicalize_jcs_string(&receipt).map_err(invalid)
}
