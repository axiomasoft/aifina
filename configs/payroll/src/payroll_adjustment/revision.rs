//! Effective attendance, retro register layers and daily claims.
use super::{AdjustmentTransaction, Result, Scope, amount, conflict, field, invalid, one};
use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, canonicalize_jcs_string};
use aifina_ports::ports::payroll::{
    HrEmploymentRecord, PayCalcRegisterRecord, PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation,
    PayrollRepoQuery,
    adjustment::{Adjustment, AdjustmentEffects, Revision, TimeEvent},
};
use aifina_tax::ports::{DualDbSqlTx, TaxStorePort};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attendance {
    work_date: BusinessDate,
    code: String,
    hours_scaled2: u16,
}

pub(super) async fn apply(
    repo: &mut impl AdjustmentTransaction,
    s: &Scope<'_>,
    p: &Value,
    source: &PrefixedUlid,
    posting: &str,
    now: i64,
) -> Result<String> {
    let (org, eid, dir) = (
        s.ctx.org_id.as_str(),
        s.emp.id.as_str(),
        s.emp.direction_id.as_str(),
    );
    let q = one(repo
        .data()
        .rows(
            "SELECT q.id, q.affected_period_month, q.corrected_shifts_jcs, i.half_month_scope
             FROM pay_retro_recalc_queue q
             JOIN seam_attendance_inbox i ON i.org_id=q.org_id AND i.id=q.inbox_id
             WHERE q.org_id=$1 AND q.employment_id=$2 AND q.direction_id=$3 AND
               q.status='PENDING_ZUP_RETRO'
             ORDER BY q.affected_period_month, q.trigger_revision_no, q.created_at_utc_ms, q.id
               LIMIT 1",
            bind![org, eid, dir],
        )
        .await?)?;
    if q["id"] != source.as_str() {
        return Err(conflict("process the earlier pending revision first"));
    }
    let economic = &q["affected_period_month"];
    if p.get("forPeriodMonth").is_some_and(|v| v != economic) {
        return Err(invalid("economic month differs from revision"));
    }
    let history = history(repo, org, &s.emp, economic, s.currency).await?;
    if let Some(id) = p["displacesEntryId"].as_str()
        && !history
            .iter()
            .any(|(c, r)| *c == s.currency && r.id.as_str() == id)
    {
        return Err(invalid("displaced register row is outside revision"));
    }
    let slot = one(repo
        .data()
        .rows(
            "SELECT CAST(base_salary_minor AS TEXT) AS salary
             FROM hr_staffing_slot
             WHERE org_id=$1 AND direction_id=$2 AND id=$3",
            bind![
                org,
                dir,
                s.emp
                    .staffing_slot_id
                    .as_ref()
                    .ok_or_else(|| invalid("missing employment salary slot"))?
                    .as_str()
            ],
        )
        .await?)?;
    let rows = repo
        .data()
        .rows(
            "SELECT t.work_date, t.code, CAST(t.hours_scaled_2 AS TEXT) AS hours, t.id
             FROM pay_timesheet_t13 t
             JOIN seam_attendance_inbox i ON t.org_id=i.org_id AND i.id=t.inbox_id
             WHERE t.org_id=$1 AND t.employment_id=$2 AND t.direction_id=$3 AND i.period_month=$4
               AND NOT EXISTS ( SELECT 1
             FROM seam_attendance_inbox newer
             WHERE newer.org_id=i.org_id AND newer.period_month=i.period_month AND
               newer.half_month_scope=i.half_month_scope AND newer.mode=i.mode AND
               newer.outcome='APPLIED' AND newer.revision_no>i.revision_no)
             ORDER BY i.received_at_utc_ms, i.revision_no, t.id",
            bind![org, eid, dir, economic.as_str()],
        )
        .await?;
    let mut schedule = BTreeMap::new();
    let mut effective = BTreeMap::new();
    for row in rows {
        let day = BusinessDate::parse(&row["work_date"]).map_err(invalid)?;
        let hours = row["hours"].parse().map_err(invalid)?;
        if hours > 0 {
            schedule.insert(day, minutes(hours)?);
        }
        effective.insert(
            day,
            (
                row["code"].clone(),
                hours,
                PrefixedUlid::parse(&row["id"]).map_err(invalid)?,
            ),
        );
    }
    if schedule.is_empty() {
        lite_schedule(repo, s, &history, &mut schedule, &mut effective).await?;
    }
    let revisions = repo
        .data()
        .rows(
            "SELECT q.id, q.corrected_shifts_jcs, i.half_month_scope
             FROM pay_retro_recalc_queue q
             JOIN seam_attendance_inbox i ON i.org_id=q.org_id AND i.id=q.inbox_id
             WHERE q.org_id=$1 AND q.employment_id=$2 AND q.direction_id=$3 AND
               q.affected_period_month=$4 AND (q.status='PROCESSED_IN_OPEN_PERIOD' OR q.id=$5)
             ORDER BY q.trigger_revision_no, q.created_at_utc_ms, q.id",
            bind![org, eid, dir, economic.as_str(), source.as_str()],
        )
        .await?;
    for r in revisions {
        let half = r["half_month_scope"] == "FIRST_HALF_1_15";
        effective.retain(|d, _| half && d.inner().day() > 15);
        let id = PrefixedUlid::parse(&r["id"]).map_err(invalid)?;
        for a in
            serde_json::from_str::<Vec<Attendance>>(&r["corrected_shifts_jcs"]).map_err(invalid)?
        {
            if !a.work_date.to_string().starts_with(economic)
                || (half && a.work_date.inner().day() > 15)
            {
                return Err(invalid("shift outside revision scope"));
            }
            if a.hours_scaled2 > 0 {
                schedule
                    .entry(a.work_date)
                    .or_insert(minutes(a.hours_scaled2)?);
            }
            effective.insert(a.work_date, (a.code, a.hours_scaled2, id.clone()));
        }
    }
    let schedule: Vec<_> = schedule.into_iter().map(|(d, n)| (d, 0..n)).collect();
    let mut events = Vec::new();
    for (date, span) in &schedule {
        if let Some((code, hours, id)) = effective.get(date) {
            let kind = s.event_kind(code, id)?;
            events.push(TimeEvent {
                source: id.clone(),
                kind: kind.into(),
                shift: (
                    *date,
                    0..if *hours == 0 {
                        span.end
                    } else {
                        minutes(*hours)?
                    },
                ),
            });
        }
    }
    let supplements = supplements(s)?;
    let plan = s.plan(Adjustment::Retro(Revision {
        revision: (source, posting, economic),
        district: s.policy["payrollDistrict"].as_str(),
        salary: Money::new(amount(&slot, "salary")?, s.currency).map_err(invalid)?,
        schedule: &schedule,
        events: &events,
        supplements: &supplements,
        history: &history,
    }))?;
    let AdjustmentEffects::Retro { deltas, owners, .. } = plan.effects else {
        return Err(invalid("unexpected payroll plan"));
    };
    let mut ids = Vec::new();
    for d in deltas {
        let previous = history
            .iter()
            .rev()
            .map(|(_, r)| r)
            .find(|r| Some(&r.id) == d.predecessor.as_ref());
        let start = BusinessDate::parse(&format!("{economic}-01")).map_err(invalid)?;
        let id = PrefixedUlid::generate("pcr").map_err(invalid)?;
        let row = PayCalcRegisterRecord {
            id: id.clone(),
            person_id: s.emp.person_id.clone(),
            employment_id: s.emp.id.clone(),
            direction_id: Some(s.emp.direction_id.clone()),
            in_period_month: posting.into(),
            for_period_month: economic.clone(),
            for_start_date: previous.map_or(start, |r| r.for_start_date),
            for_end_date: previous
                .map_or(schedule.last().map_or(start, |s| s.0), |r| r.for_end_date),
            component_class: previous.map_or("LUMP_SUM", |r| &r.component_class).into(),
            component_code: d.component,
            priority_band: previous.map_or(0, |r| r.priority_band),
            pit_income_code: previous.map_or("", |r| &r.pit_income_code).into(),
            pit_base_group: d.group,
            is_retro_delta: true,
            retro_reason: Some("RECALC_CURRENT".into()),
            is_superseded: false,
            displaces_entry_id: d.predecessor,
            worked_days_milli: d.worked_milli,
            amount_minor: d.amount.minor,
            is_sensitive_entry: true,
            source_import_key: None,
            source_import_digest: None,
            posted_entry_id: None,
        };
        repo.payroll()
            .mutate(PayrollRepoMutation::InsertPayRegisterRow(row), now)
            .await?;
        ids.push(id);
    }
    let mut days: BTreeMap<_, Vec<Value>> =
        schedule.iter().map(|(day, _)| (*day, vec![])).collect();
    for old in repo
        .data()
        .rows(
            "SELECT work_date
             FROM pay_time_claim_day
             WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND substr(work_date, 1,
               7)=$4",
            bind![org, eid, dir, economic.as_str()],
        )
        .await?
    {
        days.entry(old["work_date"].parse().map_err(invalid)?)
            .or_default();
    }
    for (owner, displaced) in owners {
        days.entry(owner.shift.0).or_default().push(json!({
            "source": owner.source, "kind": owner.kind, "start": owner.shift.1.start,
            "end": owner.shift.1.end, "displaced": displaced,
        }));
    }
    for (day, intervals) in days {
        repo.data()
            .execute(
                "INSERT INTO pay_time_claim_day(org_id, id, employment_id, direction_id, work_date,
               revision_id, intervals_jcs)
             VALUES($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(org_id, employment_id, work_date)
             DO UPDATE SET revision_id=excluded.revision_id, intervals_jcs=excluded.intervals_jcs",
                bind![
                    org,
                    PrefixedUlid::generate("clm").map_err(invalid)?.to_string(),
                    eid,
                    dir,
                    day.to_string(),
                    source.as_str(),
                    canonicalize_jcs_string(&intervals).map_err(invalid)?
                ],
            )
            .await?;
    }
    let digest = hex::encode(plan.pack_sha256);
    let result = canonicalize_jcs_string(
        &json!({"revisionId":source,"registerIds":ids,"packSha256":digest}),
    )
    .map_err(invalid)?;
    let hash = repo.request_hash().to_owned();
    repo.data()
        .execute(
            "INSERT INTO pay_revision_result(org_id, id, employment_id, direction_id,
               request_sha256, pack_sha256, result_jcs)
             VALUES($1, $2, $3, $4, $5, $6, $7)",
            bind![
                org,
                source.as_str(),
                eid,
                dir,
                hash,
                digest,
                result.as_str()
            ],
        )
        .await?;
    if repo
        .data()
        .execute(
            "UPDATE pay_retro_recalc_queue SET status='PROCESSED_IN_OPEN_PERIOD'
             WHERE org_id=$1 AND id=$2 AND status='PENDING_ZUP_RETRO'",
            bind![org, source.as_str()],
        )
        .await?
        != 1
    {
        return Err(conflict("revision no longer pending"));
    }
    Ok(result)
}

impl Scope<'_> {
    fn event_kind(&self, code: &str, source: &PrefixedUlid) -> Result<&str> {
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
}

fn supplements(s: &Scope<'_>) -> Result<BTreeMap<String, aifina_core::RationalRate>> {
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
async fn lite_schedule(
    repo: &mut impl AdjustmentTransaction,
    s: &Scope<'_>,
    history: &[(CurrencyCode, PayCalcRegisterRecord)],
    schedule: &mut BTreeMap<BusinessDate, u16>,
    events: &mut BTreeMap<BusinessDate, (String, u16, PrefixedUlid)>,
) -> Result<()> {
    for (_, r) in history
        .iter()
        .filter(|(_, r)| !r.is_retro_delta && r.component_class == "TIME_BASED")
    {
        let PayrollRepoAnswer::Dates(off) = repo
            .payroll()
            .query(PayrollRepoQuery::LoadNonWorkingDates(
                r.for_start_date,
                r.for_end_date,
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

async fn history(
    repo: &mut impl AdjustmentTransaction,
    org: &str,
    emp: &HrEmploymentRecord,
    month: &str,
    currency: CurrencyCode,
) -> Result<Vec<(CurrencyCode, PayCalcRegisterRecord)>> {
    let rows = repo
        .data()
        .rows(
            "SELECT id, in_period_month, for_start_date, for_end_date, component_class,
               component_code, CAST(priority_band AS TEXT) AS priority, pit_income_code,
               pit_base_group, CAST(worked_days_milli AS TEXT) AS units, CAST(amount_minor AS TEXT)
               AS amount, displaces_entry_id, CASE WHEN is_retro_delta THEN '1' ELSE '0' END AS
               retro, (SELECT functional_currency
             FROM fin_journal_entry j
             WHERE j.org_id=r.org_id AND j.id=r.posted_entry_id) AS currency
             FROM pay_calc_register r
             WHERE org_id=$1 AND employment_id=$2 AND person_id=$3 AND (direction_id=$4 OR
               direction_id IS NULL) AND for_period_month=$5
             ORDER BY in_period_month, created_at, id",
            bind![
                org,
                emp.id.as_str(),
                emp.person_id.as_str(),
                emp.direction_id.as_str(),
                month
            ],
        )
        .await?;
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

fn minutes(hours: u16) -> Result<u16> {
    let n = u32::from(hours) * 3;
    if n > 7200 || !n.is_multiple_of(5) {
        return Err(invalid("shift must cover whole local minutes"));
    }
    u16::try_from(n / 5).map_err(invalid)
}
