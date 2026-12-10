//! Cash installments and debt movements using the current writer's bound SQL adapter.
use super::{adjustment::*, *};
use aifina_core::{CurrencyCode, Money};
use aifina_ports::ports::payroll::{PayCalcRegisterRecord, SensitivePayrollPosting, adjustment::*};
use aifina_tax::ports::TaxStorePort;
use serde_json::json;
use std::collections::BTreeMap;

#[path = "statutory_post.rs"]
pub(super) mod statutory_post;

/// The host verifies the envelope on admission. Bind the mode to the same org's
/// activated envelope and its paired, monotonically versioned verification records.
pub(super) async fn require_slot(repo: &mut Writer<'_>, org: &str) -> Result<()> {
    let rows=repo.data().rows("SELECT s.signed_envelope_jcs AS envelope,s.payload_sha256 AS digest,b.account_id
        FROM lic_org_scope_binding b JOIN lic_scope_state s ON b.scope_key=s.scope_key
        JOIN lic_clock_anchor c ON c.scope_key=s.scope_key JOIN lic_state l ON l.id=s.lic_state_id
        WHERE b.org_id=$1 AND NOT b.over_quota_demoted AND NOT s.tamper_detected AND NOT c.tamper_detected
          AND NOT l.tamper_detected AND c.envelope_seq=s.last_accepted_envelope_seq AND l.envelope_seq=c.envelope_seq
          AND l.payload_sha256=s.payload_sha256 AND l.signed_envelope_jcs=s.signed_envelope_jcs
          AND l.verification_state<>'UNVERIFIED_LOCKED' AND s.plane_a_state IN ('VALID','EXPIRING_WARN','GRACE')",
          bind![org]).await?;
    if let [r] = rows.as_slice() {
        let signed: Value = serde_json::from_str(&r["envelope"]).map_err(invalid)?;
        let payload = &signed["payload"];
        if payload["accountId"] == r["account_id"]
            && jcs_sha256_hex(payload).map_err(invalid)? == r["digest"]
            && payload["planeCTariffler"]["activeSlots"]
                .as_array()
                .is_some_and(|slots| slots.iter().any(|slot| slot == "conf:payroll_zup"))
        {
            return Ok(());
        }
    }
    Err(ProblemDetails::from_code(
        "aifina.lic.slot_payroll_zup_required",
        "Verified payroll configuration required",
    )
    .with_status(402))
}

impl Scope<'_> {
    pub(super) fn event_kind(&self, code: &str, source: &PrefixedUlid) -> Result<&str> {
        let events = &self.pack.catalog_attrs["payroll_events"];
        let alias = events.iter().find(|(_, rule)| {
            rule.get("attendance_codes")
                .is_some_and(|codes| codes.split(',').any(|v| v == code))
                || source.prefix() == "pcr"
                    && rule
                        .get("component")
                        .is_some_and(|component| component == code)
        });
        alias
            .map(|(kind, _)| kind.as_str())
            .or_else(|| self.policy["attendanceCodes"][code].as_str())
            .ok_or_else(|| invalid(format!("unmapped attendance code {code}")))
    }

    pub(super) fn plan(&self, op: Adjustment<'_>) -> Result<AdjustmentPlan> {
        let org = &self.ctx.org_id;
        let plan = self.handler.plan_adjustment(&AdjustmentSnapshot {
            org,
            employment: &self.emp,
            active_policy: (org, self.digest, &self.pack.catalog_attrs),
            operation: op,
        })?;
        if plan.pack_sha256 != self.digest {
            return Err(invalid("adjustment pack digest mismatch"));
        }
        Ok(plan)
    }
}

pub(super) fn supplements(s: &Scope<'_>) -> Result<BTreeMap<String, aifina_core::RationalRate>> {
    let mut result = BTreeMap::new();
    for (field_name, bps, neutral) in [
        ("rk_statutory_bps", s.emp.rk_statutory_bps, 10000),
        ("sn_statutory_bps", s.emp.sn_statutory_bps, 0),
    ] {
        if bps != neutral {
            let component = field(&s.policy["payrollRateComponents"], field_name)?;
            result.insert(
                component.to_owned(),
                aifina_core::RationalRate::new(bps, 10000).map_err(invalid)?,
            );
        }
    }
    Ok(result)
}
/// Lite stores monthly day units and the source interval. Expand those records
/// against the organization's production calendar when no dated timesheet exists.
pub(super) async fn lite_schedule(
    repo: &mut Writer<'_>,
    s: &Scope<'_>,
    history: &[(CurrencyCode, PayCalcRegisterRecord)],
    schedule: &mut BTreeMap<BusinessDate, u16>,
    events: &mut BTreeMap<BusinessDate, (String, u16, PrefixedUlid)>,
) -> Result<()> {
    for (_, r) in history
        .iter()
        .filter(|(_, r)| !r.is_retro_delta && r.component_class == "TIME_BASED")
    {
        let PayrollRepoAnswer::Dates(off) = resolve(repo.query(
            PayrollRepoQuery::LoadNonWorkingDates(r.for_start_date, r.for_end_date),
        ))
        .await?
        else {
            return Err(invalid("missing production calendar"));
        };
        let minutes = s.policy["scheduledMinutes"].as_u64().unwrap_or(1440);
        let minutes = u16::try_from(minutes).map_err(invalid)?;
        let mut day = r.for_start_date;
        while day <= r.for_end_date {
            if !off.contains(&day) {
                schedule.insert(day, minutes);
                events.insert(day, (r.component_code.clone(), 0, r.id.clone()));
            }
            day = day.checked_add_days(1).map_err(invalid)?;
        }
    }
    Ok(())
}

pub(super) async fn history(
    repo: &mut Writer<'_>,
    emp: &HrEmploymentRecord,
    month: &str,
    currency: CurrencyCode,
) -> Result<Vec<(CurrencyCode, PayCalcRegisterRecord)>> {
    let org = repo.ctx.org_id.as_str();
    let rows=repo.data().rows("SELECT id,in_period_month,for_start_date,for_end_date,component_class,component_code,CAST(priority_band AS TEXT) AS priority,pit_income_code,pit_base_group,CAST(worked_days_milli AS TEXT) AS units,CAST(amount_minor AS TEXT) AS amount,displaces_entry_id,CASE WHEN is_retro_delta THEN '1' ELSE '0' END AS retro,
        (SELECT functional_currency FROM fin_journal_entry j WHERE j.org_id=r.org_id AND j.id=r.posted_entry_id) AS currency
        FROM pay_calc_register r WHERE org_id=$1 AND employment_id=$2 AND person_id=$3 AND (direction_id=$4 OR direction_id IS NULL) AND for_period_month=$5 ORDER BY in_period_month,created_at,id", bind![org,emp.id.as_str(),emp.person_id.as_str(),emp.direction_id.as_str(),month]).await?;
    rows.into_iter()
        .map(|r| {
            Ok((
                r.get("currency")
                    .map(|c| c.parse())
                    .transpose()
                    .map_err(invalid)?
                    .unwrap_or(currency),
                PayCalcRegisterRecord {
                    id: PrefixedUlid::parse(&r["id"]).map_err(invalid)?,
                    employment_id: emp.id.clone(),
                    person_id: emp.person_id.clone(),
                    direction_id: Some(emp.direction_id.clone()),
                    in_period_month: r["in_period_month"].clone(),
                    for_period_month: month.into(),
                    for_start_date: r["for_start_date"].parse().map_err(invalid)?,
                    for_end_date: r["for_end_date"].parse().map_err(invalid)?,
                    component_class: r["component_class"].clone(),
                    component_code: r["component_code"].clone(),
                    priority_band: r["priority"].parse().map_err(invalid)?,
                    pit_income_code: r["pit_income_code"].clone(),
                    pit_base_group: r["pit_base_group"].clone(),
                    worked_days_milli: amount(&r, "units")?,
                    amount_minor: amount(&r, "amount")?,
                    displaces_entry_id: r
                        .get("displaces_entry_id")
                        .map(|v| PrefixedUlid::parse(v))
                        .transpose()
                        .map_err(invalid)?,
                    is_retro_delta: r["retro"] == "1",
                    is_superseded: false,
                    is_sensitive_entry: true,
                    source_import_key: None,
                    source_import_digest: None,
                    posted_entry_id: None,
                    retro_reason: None,
                },
            ))
        })
        .collect()
}

pub(super) async fn post(
    repo: &mut Writer<'_>,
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
    let mut db = repo.data();
    let prior=db.rows("SELECT accrual_month,cash_date,carry_jcs FROM hr_pay_period_tranche WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND currency=$4 ORDER BY cash_date DESC,created_at DESC,id DESC",bind![org,eid,dir,c]).await?;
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
    let totals=db.rows("SELECT r.pit_base_group,CAST(SUM(r.amount_minor) AS TEXT) AS amount,
        CASE WHEN COUNT(r.posted_entry_id)=COUNT(j.id) THEN '1' ELSE '0' END AS matched
        FROM pay_calc_register r LEFT JOIN fin_journal_entry j ON j.org_id=r.org_id AND j.id=r.posted_entry_id AND j.functional_currency=$6
        WHERE r.org_id=$1 AND r.employment_id=$2 AND (r.direction_id=$3 OR r.direction_id IS NULL) AND r.in_period_month=$4
          AND r.person_id=$5 AND NOT r.is_superseded GROUP BY r.pit_base_group",bind![org,eid,dir,month,s.emp.person_id.as_str(),c]).await?;
    let mut planned = 0i64;
    for r in totals {
        if r["matched"] != "1" {
            return Err(invalid("missing payout posting or currency mismatch"));
        }
        let n = amount(&r, "amount")?;
        planned = planned
            .checked_add(n)
            .ok_or_else(|| invalid("plan overflow"))?;
        bases.push((
            r["pit_base_group"].clone(),
            Money::new(n, s.currency).map_err(invalid)?,
        ));
    }
    let prior_paid=one(db.rows("SELECT CAST(COALESCE(SUM(actual_minor),0) AS TEXT) AS paid FROM hr_pay_period_tranche WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND currency=$4 AND accrual_month=$5",bind![org,eid,dir,c,month]).await?)?;
    let mut debt = 0;
    let mut issued = 0;
    let mut accrued = 0;
    let grounds=db.rows("SELECT q.id FROM pay_retro_recalc_queue q JOIN pay_revision_result r ON r.org_id=q.org_id AND r.id=q.id WHERE q.org_id=$1 AND q.employment_id=$2 AND q.direction_id=$3 AND q.affected_period_month<=$4 AND q.status='PROCESSED_IN_OPEN_PERIOD' ORDER BY q.affected_period_month,q.trigger_revision_no,q.id",bind![org,eid,dir,month]).await?;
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
        let r=one(db.rows("SELECT q.affected_period_month FROM pay_retro_recalc_queue q JOIN pay_revision_result r ON r.org_id=q.org_id AND r.id=q.id WHERE q.org_id=$1 AND q.employment_id=$2 AND q.direction_id=$3 AND q.id=$4 AND q.status='PROCESSED_IN_OPEN_PERIOD'",bind![org,eid,dir,g.as_str()]).await?)?;
        let economic = r["affected_period_month"].as_str();
        let other=db.rows("SELECT b.ground_id FROM pay_retro_advance_balance b JOIN pay_retro_recalc_queue q ON q.org_id=b.org_id AND q.id=b.ground_id WHERE b.org_id=$1 AND b.employment_id=$2 AND b.direction_id=$3 AND b.currency=$4 AND q.affected_period_month=$5 AND b.ground_id<>$6",bind![org,eid,dir,c,economic,g.as_str()]).await?;
        if !other.is_empty() {
            return Err(conflict("existing debt ground owns this economic period"));
        }
        let r=one(db.rows("SELECT CAST(COALESCE(SUM(CASE WHEN accrual_month=$5 THEN actual_minor ELSE 0 END),0) AS TEXT) AS paid,CAST(COALESCE(SUM(CASE WHEN ground_id=$6 THEN offset_minor ELSE 0 END),0) AS TEXT) AS recovered FROM hr_pay_period_tranche WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND currency=$4",bind![org,eid,dir,c,economic,g.as_str()]).await?)?;
        issued = amount(&r, "paid")?
            .checked_sub(amount(&r, "recovered")?)
            .ok_or_else(|| invalid("recovery overflow"))?;
        let r=one(db.rows("SELECT CAST(COALESCE(SUM(amount_minor),0) AS TEXT) AS accrued FROM pay_calc_register WHERE org_id=$1 AND employment_id=$2 AND (direction_id=$3 OR direction_id IS NULL) AND for_period_month=$4",bind![org,eid,dir,economic]).await?)?;
        accrued = amount(&r, "accrued")?;
        if let Some(r)=db.rows("SELECT CAST(balance_minor AS TEXT) AS balance FROM pay_retro_advance_balance WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND ground_id=$4 AND currency=$5",bind![org,eid,dir,g.as_str(),c]).await?.first(){debt=amount(r,"balance")?;}
    }
    let debt_id = ground.as_ref().unwrap_or(id);
    let mut authority = None;
    let requested = p["consentId"].as_str().unwrap_or("");
    let eligible=db.rows("SELECT id,kind,valid_from,valid_to,CAST(authorized_minor-used_minor AS TEXT) AS remaining
        FROM pay_employee_kedo_consent WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND person_id=$4 AND ground_id=$5 AND currency=$6
        AND ($7='' OR id=$7) AND verified AND NOT revoked AND $8 BETWEEN valid_from AND valid_to AND authorized_minor>used_minor ORDER BY valid_to,id",
        bind![org,eid,dir,s.emp.person_id.as_str(),debt_id.as_str(),c,requested,date.to_string()]).await?;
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
    let tax = src
        .cash(&mut db, &statutory_post::Host, &cash_bases)
        .await?;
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
    if offset.minor>0 && db.execute("UPDATE pay_employee_kedo_consent SET used_minor=used_minor+$1 WHERE org_id=$2 AND id=$3 AND employment_id=$4 AND direction_id=$5 AND authorized_minor-used_minor >= $1",bind![offset.minor,org,consent,eid,dir]).await?!=1{return Err(conflict("consent exhausted"));}
    if let Some(g) = &ground {
        db.execute("INSERT INTO pay_retro_advance_balance(org_id,id,employment_id,direction_id,ground_id,currency,balance_minor) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(org_id,employment_id,ground_id,currency) DO UPDATE SET balance_minor=excluded.balance_minor",bind![org,PrefixedUlid::generate("bal").map_err(invalid)?.to_string(),eid,dir,g.as_str(),c,balance.minor]).await?;
    }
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
        let PayrollRepoReceipt::Entry(entry) =
            resolve(repo.mutate(PayrollRepoMutation::PostSensitiveEntry(m), now)).await?
        else {
            return Err(invalid("missing sealed payroll entry"));
        };
        entry.to_string()
    } else {
        String::new()
    };
    let tax_entries = statutory_post::journal(repo, s, &src, "payable", &tax.credits).await?;
    let digest = hex::encode(plan.pack_sha256);
    let result=canonicalize_jcs_string(&json!({"payoutId":id,"cashDate":date,"accrualMonth":month,"net":net,"withholding":withheld,"taxEntryIds":tax_entries,"offset":offset,"balance":balance,"cashBases":cash_bases,"packSha256":digest})).map_err(invalid)?;
    let hash = repo.req_hash.clone();
    repo.data().execute("INSERT INTO hr_pay_period_tranche(org_id,id,employment_id,direction_id,kind,accrual_month,cash_date,currency,actual_minor,net_minor,offset_minor,ground_id,consent_id,posted_entry_id,cash_bases_jcs,carry_jcs,request_sha256,pack_sha256,result_jcs,created_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,NULLIF($12,''),NULLIF($13,''),NULLIF($14,''),$15,$16,$17,$18,$19,$20)",bind![org,id.as_str(),eid,dir,kind,month,date.to_string(),c,actual.minor,net.minor,offset.minor,ground.as_ref().map_or("",PrefixedUlid::as_str),consent,entry,canonicalize_jcs_string(&cash_bases).map_err(invalid)?,canonicalize_jcs_string(&carry).map_err(invalid)?,hash,digest,result.as_str(),now]).await?;
    tax.persist(&mut repo.data()).await?;
    Ok(result)
}

pub(super) fn minutes(hours: u16) -> Result<u16> {
    let n = u32::from(hours) * 3;
    if n > 7200 || !n.is_multiple_of(5) {
        return Err(invalid("shift must cover whole local minutes"));
    }
    u16::try_from(n / 5).map_err(invalid)
}
