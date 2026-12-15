//! Cash installments, offset authority and debt movements.
use super::{
    AdjustmentTransaction, Result, Scope, amount, conflict, field, invalid, one, statutory_post,
};
use aifina_core::{BusinessDate, Money, PrefixedUlid, canonicalize_jcs_string};
use aifina_ports::ports::payroll::{
    PayrollRepo, PayrollRepoMutation, PayrollRepoReceipt, SensitivePayrollPosting,
    adjustment::{Adjustment, AdjustmentEffects, OffsetAuthority, Payment},
};
use aifina_tax::ports::{DualDbSqlTx, TaxStorePort};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) async fn post(
    repo: &mut impl AdjustmentTransaction,
    s: &Scope<'_>,
    p: &Value,
    id: &PrefixedUlid,
    date: BusinessDate,
    now: i64,
) -> Result<String> {
    let (org, eid, dir) = (
        s.ctx.org_id.as_str(),
        s.emp.id.as_str(),
        s.emp.direction_id.as_str(),
    );
    let month = field(p, "accrualMonth")?;
    let kind = field(p, "kind")?;
    let actual: Money = serde_json::from_value(p["actual"].clone()).map_err(invalid)?;
    if actual.currency != s.currency || !matches!(kind, "ADVANCE_H1" | "FINAL_H2" | "INTER_CYCLE") {
        return Err(invalid("invalid installment currency or kind"));
    }
    let c = s.currency.as_str();
    let host = repo.pack_host();
    let mut db = repo.data();
    let prior = db
        .rows(
            "SELECT accrual_month, cash_date, carry_jcs
             FROM hr_pay_period_tranche
             WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND currency=$4
             ORDER BY cash_date DESC, created_at DESC, id DESC",
            bind![org, eid, dir, c],
        )
        .await?;
    if prior.first().is_some_and(|r| {
        r["cash_date"].as_str() > date.to_string().as_str() || r["accrual_month"].as_str() > month
    }) {
        return Err(conflict("installment precedes an existing payout"));
    }
    let mut bases = Vec::new();
    if let Some(row) = prior.iter().find(|r| r["accrual_month"] != month) {
        for (k, v) in
            serde_json::from_str::<BTreeMap<String, Money>>(&row["carry_jcs"]).map_err(invalid)?
        {
            bases.push((
                k.strip_prefix("pit.carry_neg::")
                    .ok_or_else(|| invalid("invalid carry key"))?
                    .into(),
                v,
            ));
        }
    }
    // Every posted register row must point at a journal entry in the payout currency. This is
    // an existence probe; the totals below read only the payroll register (L06 keeps journal
    // aggregation inside SemanticQuery).
    let unposted = db
        .rows(
            "SELECT r.id FROM pay_calc_register r
             WHERE r.org_id=$1 AND r.employment_id=$2 AND (r.direction_id=$3 OR r.direction_id IS NULL) AND
               r.in_period_month=$4 AND r.person_id=$5 AND NOT r.is_superseded AND
               r.posted_entry_id IS NOT NULL AND NOT EXISTS (
                 SELECT 1 FROM fin_journal_entry j
                 WHERE j.org_id=r.org_id AND j.id=r.posted_entry_id AND j.functional_currency=$6)
             LIMIT 1",
            bind![org, eid, dir, month, s.emp.person_id.as_str(), c],
        )
        .await?;
    if !unposted.is_empty() {
        return Err(invalid("missing payout posting or currency mismatch"));
    }
    let totals = db
        .rows(
            "SELECT r.pit_base_group, CAST(SUM(r.amount_minor) AS TEXT) AS amount
             FROM pay_calc_register r
             WHERE r.org_id=$1 AND r.employment_id=$2 AND (r.direction_id=$3 OR r.direction_id IS NULL) AND
               r.in_period_month=$4 AND r.person_id=$5 AND NOT r.is_superseded
             GROUP BY r.pit_base_group",
            bind![org, eid, dir, month, s.emp.person_id.as_str()],
        )
        .await?;
    let mut planned = 0i64;
    for r in totals {
        let n = amount(&r, "amount")?;
        planned = planned
            .checked_add(n)
            .ok_or_else(|| invalid("plan overflow"))?;
        bases.push((
            r["pit_base_group"].clone(),
            Money::new(n, s.currency).map_err(invalid)?,
        ));
    }
    let prior_paid = one(db
        .rows(
            "SELECT CAST(COALESCE(SUM(actual_minor), 0) AS TEXT) AS paid
             FROM hr_pay_period_tranche
             WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND currency=$4 AND
               accrual_month=$5",
            bind![org, eid, dir, c, month],
        )
        .await?)?;
    let mut debt = 0;
    let mut issued = 0;
    let mut accrued = 0;
    let grounds = db
        .rows(
            "SELECT q.id
             FROM pay_retro_recalc_queue q
             JOIN pay_revision_result r ON r.org_id=q.org_id AND r.id=q.id
             WHERE q.org_id=$1 AND q.employment_id=$2 AND q.direction_id=$3 AND
               q.affected_period_month<=$4 AND q.status='PROCESSED_IN_OPEN_PERIOD'
             ORDER BY q.affected_period_month, q.trigger_revision_no, q.id",
            bind![org, eid, dir, month],
        )
        .await?;
    let ground = match p.get("groundId").filter(|v| !v.is_null()) {
        Some(value) => Some(
            PrefixedUlid::parse(value.as_str().ok_or_else(|| invalid("groundId"))?)
                .map_err(invalid)?,
        ),
        None => match grounds.as_slice() {
            [] => None,
            [r] => Some(PrefixedUlid::parse(&r["id"]).map_err(invalid)?),
            _ => return Err(invalid("select a processed debt ground")),
        },
    };
    if let Some(g) = &ground {
        let r = one(db
            .rows(
                "SELECT q.affected_period_month
             FROM pay_retro_recalc_queue q
             JOIN pay_revision_result r ON r.org_id=q.org_id AND r.id=q.id
             WHERE q.org_id=$1 AND q.employment_id=$2 AND q.direction_id=$3 AND q.id=$4 AND
               q.status='PROCESSED_IN_OPEN_PERIOD'",
                bind![org, eid, dir, g.as_str()],
            )
            .await?)?;
        let economic = r["affected_period_month"].as_str();
        let other = db
            .rows(
                "SELECT b.ground_id
             FROM pay_retro_advance_balance b
             JOIN pay_retro_recalc_queue q ON q.org_id=b.org_id AND q.id=b.ground_id
             WHERE b.org_id=$1 AND b.employment_id=$2 AND b.direction_id=$3 AND b.currency=$4 AND
               q.affected_period_month=$5 AND b.ground_id<>$6",
                bind![org, eid, dir, c, economic, g.as_str()],
            )
            .await?;
        if !other.is_empty() {
            return Err(conflict("existing debt ground owns this economic period"));
        }
        let r=one(db.rows(
            "SELECT CAST(COALESCE(SUM(CASE WHEN accrual_month=$5 THEN actual_minor ELSE 0 END), 0)
               AS TEXT) AS paid, CAST(COALESCE(SUM(CASE WHEN ground_id=$6 THEN offset_minor ELSE 0
               END), 0) AS TEXT) AS recovered
             FROM hr_pay_period_tranche
             WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND currency=$4",
            bind![org,eid,dir,c,economic,g.as_str()],
        ).await?)?;
        issued = amount(&r, "paid")?
            .checked_sub(amount(&r, "recovered")?)
            .ok_or_else(|| invalid("recovery overflow"))?;
        let r = one(db
            .rows(
                "SELECT CAST(COALESCE(SUM(amount_minor), 0) AS TEXT) AS accrued
             FROM pay_calc_register
             WHERE org_id=$1 AND employment_id=$2 AND (direction_id=$3 OR direction_id IS NULL) AND
               for_period_month=$4",
                bind![org, eid, dir, economic],
            )
            .await?)?;
        accrued = amount(&r, "accrued")?;
        if let Some(r) = db
            .rows(
                "SELECT CAST(balance_minor AS TEXT) AS balance
             FROM pay_retro_advance_balance
             WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND ground_id=$4 AND
               currency=$5",
                bind![org, eid, dir, g.as_str(), c],
            )
            .await?
            .first()
        {
            debt = amount(r, "balance")?;
        }
    }
    let debt_id = ground.as_ref().unwrap_or(id);
    let mut authority = None;
    let requested = p["consentId"].as_str().unwrap_or("");
    let eligible = db
        .rows(
            "SELECT id, kind, valid_from, valid_to, CAST(authorized_minor-used_minor AS TEXT) AS
               remaining
             FROM pay_employee_kedo_consent
             WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND person_id=$4 AND
               ground_id=$5 AND currency=$6 AND ($7='' OR id=$7) AND verified AND NOT revoked AND
               $8 BETWEEN valid_from AND valid_to AND authorized_minor>used_minor
             ORDER BY valid_to, id",
            bind![
                org,
                eid,
                dir,
                s.emp.person_id.as_str(),
                debt_id.as_str(),
                c,
                requested,
                date.to_string()
            ],
        )
        .await?;
    let mut consent = "";
    if let Some(r) = eligible.first() {
        consent = &r["id"];
        authority = Some(OffsetAuthority {
            kind: r["kind"].clone(),
            subject: (s.emp.person_id.clone(), debt_id.clone()),
            dates: r["valid_from"].parse().map_err(invalid)?
                ..=r["valid_to"].parse().map_err(invalid)?,
            remaining: Money::new(amount(r, "remaining")?, s.currency).map_err(invalid)?,
        });
    }
    if !requested.is_empty() && requested != consent {
        return Err(invalid("consent does not authorize this payment"));
    }
    let prior_paid_minor = amount(&prior_paid, "paid")?;
    let plan_payment = |withheld| {
        s.plan(Adjustment::Tranche(Payment {
            date,
            actual,
            planned_minor: planned,
            prior_paid_minor,
            bases: &bases,
            paid_and_accrued: (issued, accrued),
            debt: (debt_id, debt),
            withholding: ("ordinary", withheld),
            prior_offset_minor: 0,
            authority: authority.as_ref(),
        }))
    };
    let AdjustmentEffects::Tranche { cash_bases, .. } = plan_payment(0)?.effects else {
        return Err(invalid("missing allocated cash bases"));
    };
    let src = statutory_post::source(s, id, date, now);
    let tax = src.cash(&mut db, &host, &cash_bases).await?;
    let withheld = tax
        .credits
        .values()
        .try_fold(Money::zero(s.currency), |sum, m| sum.checked_add(*m))
        .map_err(invalid)?;
    let plan = plan_payment(withheld.minor)?;
    let AdjustmentEffects::Tranche {
        cash_bases,
        carry,
        net,
        offset,
        balance: (account, balance, change),
    } = plan.effects
    else {
        return Err(invalid("unexpected tranche plan"));
    };
    if offset.minor > 0
        && db
            .execute(
                "UPDATE pay_employee_kedo_consent SET used_minor=used_minor+$1
             WHERE org_id=$2 AND id=$3 AND employment_id=$4 AND direction_id=$5 AND
               authorized_minor-used_minor >= $1",
                bind![offset.minor, org, consent, eid, dir],
            )
            .await?
            != 1
    {
        return Err(conflict("consent exhausted"));
    }
    if let Some(g) = &ground {
        db.execute(
            "INSERT INTO pay_retro_advance_balance(org_id, id, employment_id, direction_id,
               ground_id, currency, balance_minor)
             VALUES($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(org_id, employment_id, ground_id, currency)
             DO UPDATE SET balance_minor=excluded.balance_minor",
            bind![
                org,
                PrefixedUlid::generate("bal").map_err(invalid)?.to_string(),
                eid,
                dir,
                g.as_str(),
                c,
                balance.minor
            ],
        )
        .await?;
    }
    drop(db);
    let entry = if change.minor != 0 {
        let payable = field(&s.policy["payrollAccounts"]["RSBU"]["payable"], "code")?.to_owned();
        let (dr, cr) = if change.minor > 0 {
            (account, payable)
        } else {
            (payable, account)
        };
        let m = SensitivePayrollPosting {
            occurred_on: date,
            currency: s.currency,
            debit_account_code: dr,
            credit_account_code: cr,
            amount_minor: change
                .minor
                .checked_abs()
                .ok_or_else(|| invalid("movement overflow"))?,
            direction_id: Some(s.emp.direction_id.clone()),
            article_id: None,
            party_id: None,
            contract_id: None,
            description: "Payroll debt adjustment".into(),
        };
        let PayrollRepoReceipt::Entry(entry) = repo
            .payroll()
            .mutate(PayrollRepoMutation::PostSensitiveEntry(m), now)
            .await?
        else {
            return Err(invalid("missing sealed payroll entry"));
        };
        entry.to_string()
    } else {
        String::new()
    };
    let tax_entries = statutory_post::journal(repo, s, &src, "payable", &tax.credits).await?;
    let digest = hex::encode(plan.pack_sha256);
    let result = canonicalize_jcs_string(&json!({
        "payoutId": id, "cashDate": date, "accrualMonth": month, "net": net,
        "withholding": withheld, "taxEntryIds": tax_entries,
        "offset": offset, "balance": balance, "cashBases": cash_bases, "packSha256": digest,
    }))
    .map_err(invalid)?;
    let hash = repo.request_hash().to_owned();
    repo.data()
        .execute(
            "INSERT INTO hr_pay_period_tranche(org_id, id, employment_id, direction_id, kind,
               accrual_month, cash_date, currency, actual_minor, net_minor, offset_minor,
               ground_id, consent_id, posted_entry_id, cash_bases_jcs, carry_jcs, request_sha256,
               pack_sha256, result_jcs, created_at)
             VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NULLIF($12, ''), NULLIF($13, ''),
               NULLIF($14, ''), $15, $16, $17, $18, $19, $20)",
            bind![
                org,
                id.as_str(),
                eid,
                dir,
                kind,
                month,
                date.to_string(),
                c,
                actual.minor,
                net.minor,
                offset.minor,
                ground.as_ref().map_or("", PrefixedUlid::as_str),
                consent,
                entry,
                canonicalize_jcs_string(&cash_bases).map_err(invalid)?,
                canonicalize_jcs_string(&carry).map_err(invalid)?,
                hash,
                digest,
                result.as_str(),
                now
            ],
        )
        .await?;
    tax.persist(&mut repo.data()).await?;
    Ok(result)
}
