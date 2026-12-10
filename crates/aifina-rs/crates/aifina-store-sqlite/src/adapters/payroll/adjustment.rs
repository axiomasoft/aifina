//! Transactional admission, effective attendance history and register layers on both writers.
use super::{tranche::minutes, *};
use aifina_core::{CurrencyCode, Money};
use aifina_ports::ports::payroll::{PayCalcRegisterRecord, adjustment::*};
use aifina_tax::{domain::pack::PackData, ports::TaxStorePort};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

impl Writer<'_> {
    pub(super) fn data(&mut self) -> crate::adapters::tax::transaction::Transaction<'_> {
        crate::adapters::tax::transaction::Transaction(self.conn)
    }
}
pub(super) type Result<T> = std::result::Result<T, ProblemDetails>;
pub(super) type Fields = BTreeMap<String, String>;
pub(super) fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.invalid_adjustment", e.to_string()).with_status(422)
}
pub(super) fn conflict(e: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.conflict", e).with_status(409)
}
pub(super) fn one(mut rows: Vec<Fields>) -> Result<Fields> {
    rows.pop()
        .filter(|_| rows.is_empty())
        .ok_or_else(|| invalid("expected one scoped payroll record"))
}
pub(super) fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| invalid(k))
}
pub(super) fn amount(row: &Fields, k: &str) -> Result<i64> {
    row[k].parse().map_err(invalid)
}
macro_rules! bind { ($($v:expr),* $(,)?) => {vec![$(aifina_tax::ports::Param::from($v)),*]} }
pub(super) use bind;

pub(super) fn handles(key: &str, p: &Value) -> bool {
    matches!(key, "payroll.retro.recalculate" | "payroll.tranche.post")
        || key == "payroll.run.post"
            && (p["operation"] == "settle_contributions"
                || p["isRetroDelta"] == true
                || !p["displacesEntryId"].is_null()
                || p["inPeriodMonth"] != p["forPeriodMonth"]
                || !p["revisionId"].is_null())
}

pub(super) struct Scope<'a> {
    pub ctx: &'a TenantCtx,
    pub emp: HrEmploymentRecord,
    pub currency: CurrencyCode,
    pub pack: PackData,
    pub digest: [u8; 32],
    pub policy: Value,
    pub handler: &'a dyn PayrollCommandHandler,
}
pub(super) async fn run(
    repo: &mut Writer<'_>,
    handler: &dyn PayrollCommandHandler,
    key: &str,
    p: &Value,
    now: i64,
) -> Result<(String, bool)> {
    let ctx = repo.ctx;
    let org = ctx.org_id.as_str();
    if !ctx.read_sensitive {
        return Err(denied());
    }
    let tranche = key == "payroll.tranche.post";
    let settle = key == "payroll.run.post" && p["operation"] == "settle_contributions";
    let statutory = tranche || settle;
    if statutory {
        aifina_tax::adapters::dispatch::authorize(
            ctx,
            command_ability(key),
            env!("CARGO_PKG_NAME") == "aifina-store-sqlite",
        )?;
        if p.get("orgId").is_some_and(|v| v != org) || settle && ctx.visible_direction_ids != "*" {
            return Err(denied());
        }
        aifina_tax::adapters::dispatch::verify_org(&mut repo.data(), ctx).await?;
    }
    if !matches!(resolve(repo.query(PayrollRepoQuery::LoadEngineMode)).await?,PayrollRepoAnswer::EngineMode(m) if m=="ZUP_FULL")
    {
        return Err(if key == "payroll.run.post" {
            ProblemDetails::from_code(
                "aifina.payroll.m1_retro_forbidden",
                "ERR_PAY_M1_RETRO_FORBIDDEN",
            )
            .with_status(422)
        } else {
            denied()
        });
    }
    super::tranche::require_slot(repo, org).await?;
    let (source_key, period_key) = if tranche {
        ("payoutId", "accrualMonth")
    } else if settle {
        ("calculationId", "forPeriodMonth")
    } else {
        ("revisionId", "inPeriodMonth")
    };
    let source = PrefixedUlid::parse(field(p, source_key)?).map_err(invalid)?;
    let month = field(p, period_key)?;
    let first = BusinessDate::parse(&format!("{month}-01")).map_err(invalid)?;
    let date = if tranche {
        BusinessDate::parse(field(p, "cashDate")?).map_err(invalid)?
    } else if settle {
        BusinessDate::parse(&first.inner().last_of_month().to_string()).map_err(invalid)?
    } else {
        first
    };
    let eid = if settle {
        let person = PrefixedUlid::parse(field(p, "personId")?).map_err(invalid)?;
        let rows=repo.data().rows("SELECT (SELECT e.id FROM hr_employment e
            JOIN pay_calc_register r ON r.org_id=e.org_id AND r.employment_id=e.id AND r.person_id=e.person_id
            WHERE e.org_id=h.org_id AND e.person_id=h.id AND r.for_period_month=$3 ORDER BY e.hired_on,e.id LIMIT 1) AS employment_id
            FROM hr_person h WHERE h.org_id=$1 AND h.id=$2",bind![org,person.as_str(),month]).await?;
        rows.first()
            .ok_or_else(denied)?
            .get("employment_id")
            .ok_or_else(|| invalid("missing person/month accruals"))?
            .clone()
    } else if tranche {
        field(p, "employmentId")?.to_owned()
    } else {
        one(repo
            .data()
            .rows(
                "SELECT employment_id FROM pay_retro_recalc_queue WHERE org_id=$1 AND id=$2",
                bind![org, source.as_str()],
            )
            .await?)?["employment_id"]
            .clone()
    };
    let PayrollRepoAnswer::Employment(Some(emp)) = resolve(repo.query(
        PayrollRepoQuery::LoadEmployment(PrefixedUlid::parse(&eid).map_err(invalid)?),
    ))
    .await?
    else {
        return Err(denied());
    };
    if !(ctx.visible_direction_ids == "*"
        || ctx
            .visible_direction_ids
            .split(',')
            .any(|d| d.trim() == emp.direction_id.as_str()))
    {
        return Err(denied());
    }
    if p.get("directionId")
        .is_some_and(|v| v != emp.direction_id.as_str())
        || p.get("employmentId").is_some_and(|v| v != &eid)
        || p.get("personId")
            .is_some_and(|v| v != emp.person_id.as_str())
        || p.get("orgId").is_some_and(|v| v != org)
    {
        return Err(denied());
    }
    super::lock_close(&mut repo.data(), org).await?;
    if statutory {
        repo.data().lock(org, emp.person_id.as_str()).await?;
        repo.data().lock(org, source.as_str()).await?;
    }
    let (table, hash) = if tranche {
        ("hr_pay_period_tranche", "request_sha256")
    } else if settle {
        ("pay_earnings_posting", "source_sha256")
    } else {
        ("pay_revision_result", "request_sha256")
    };
    let replay=repo.data().rows(&format!("SELECT employment_id,direction_id,{hash} AS request_sha256,result_jcs FROM {table} WHERE org_id=$1 AND id=$2"),bind![org,source.as_str()]).await?;
    if let Some(row) = replay.first() {
        if ctx.visible_direction_ids != "*"
            && !ctx
                .visible_direction_ids
                .split(',')
                .any(|d| d.trim() == row["direction_id"])
        {
            return Err(denied());
        }
        if tranche && ctx.visible_direction_ids != "*" {
            let receipt: Value = serde_json::from_str(&row["result_jcs"]).map_err(invalid)?;
            if receipt.get("withholding").is_some() {
                return Err(denied());
            }
        }
        // The calculation belongs to the person even if the representative contract changes.
        return if (settle || row["employment_id"] == eid) && row["request_sha256"] == repo.req_hash
        {
            Ok((row["result_jcs"].clone(), false))
        } else {
            Err(conflict(
                "adjustment source already used with different parameters",
            ))
        };
    }
    if statutory && ctx.visible_direction_ids != "*" {
        return Err(denied());
    }
    let posting = date.to_string();
    if !repo.data().rows("SELECT period_id FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND period_id=$2 AND lock_status<>'OPEN'",bind![org,&posting[..7]]).await?.is_empty(){return Err(conflict("posting period is closed"));}
    let currency = one(repo
        .data()
        .rows(
            "SELECT functional_currency FROM core_organization WHERE id=$1",
            bind![org],
        )
        .await?)?["functional_currency"]
        .parse()
        .map_err(invalid)?;
    let mut active = None;
    for row in repo.data().rows("SELECT content_sha256,pack_data_jcs FROM tax_pack_install WHERE tenant_id=$1 AND org_id=$2 AND status='ACTIVE' AND installed_at_ms<=$3",bind![ctx.tenant_id.as_str(),org,now]).await?{
        let pack:PackData=serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)?;
        if pack.catalog_attrs.contains_key("payroll_events"){
            let mut digest=[0;32];hex::decode_to_slice(&row["content_sha256"],&mut digest).map_err(invalid)?;
            if active.replace((pack,digest)).is_some(){return Err(invalid("ambiguous active payroll pack"));}
        }
    }
    let (pack, digest) = active.ok_or_else(|| invalid("missing active payroll pack"))?;
    if statutory
        && p.get("packSha256")
            .is_some_and(|v| v != hex::encode(digest).as_str())
    {
        return Err(conflict("payroll pack version changed"));
    }
    let policy=repo.data().rows("SELECT policy_jcs FROM fin_statutory_policy_version WHERE org_id=$1 AND valid_from<=$2 AND recorded_at<=$3 ORDER BY valid_from DESC,recorded_at DESC,id DESC LIMIT 1",bind![org,date.to_string(),now]).await?;
    let policy = policy
        .first()
        .map(|r| serde_json::from_str(&r["policy_jcs"]))
        .transpose()
        .map_err(invalid)?
        .unwrap_or(Value::Null);
    let s = Scope {
        ctx,
        emp,
        currency,
        pack,
        digest,
        policy,
        handler,
    };
    let result = if tranche {
        super::tranche::post(repo, &s, p, &source, date, now).await?
    } else if settle {
        super::tranche::statutory_post::settle(repo, &s, &source, date, now).await?
    } else {
        retro(repo, &s, p, &source, month, now).await?
    };
    Ok((result, true))
}
fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "Payroll adjustment outside admitted scope",
    )
    .with_status(403)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attendance {
    work_date: BusinessDate,
    code: String,
    hours_scaled2: u16,
}

async fn retro(
    repo: &mut Writer<'_>,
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
    let q=one(repo.data().rows("SELECT q.id,q.affected_period_month,q.corrected_shifts_jcs,i.half_month_scope FROM pay_retro_recalc_queue q JOIN seam_attendance_inbox i ON i.org_id=q.org_id AND i.id=q.inbox_id WHERE q.org_id=$1 AND q.employment_id=$2 AND q.direction_id=$3 AND q.status='PENDING_ZUP_RETRO' ORDER BY q.affected_period_month,q.trigger_revision_no,q.created_at_utc_ms,q.id LIMIT 1",bind![org,eid,dir]).await?)?;
    if q["id"] != source.as_str() {
        return Err(conflict("process the earlier pending revision first"));
    }
    let economic = &q["affected_period_month"];
    if p.get("forPeriodMonth").is_some_and(|v| v != economic) {
        return Err(invalid("economic month differs from revision"));
    }
    let history = super::tranche::history(repo, &s.emp, economic, s.currency).await?;
    if let Some(id) = p["displacesEntryId"].as_str()
        && !history
            .iter()
            .any(|(c, r)| *c == s.currency && r.id.as_str() == id)
    {
        return Err(invalid("displaced register row is outside revision"));
    }
    let slot=one(repo.data().rows("SELECT CAST(base_salary_minor AS TEXT) AS salary FROM hr_staffing_slot WHERE org_id=$1 AND direction_id=$2 AND id=$3",bind![org,dir,s.emp.staffing_slot_id.as_ref().ok_or_else(||invalid("missing employment salary slot"))?.as_str()]).await?)?;
    let rows=repo.data().rows("SELECT t.work_date,t.code,CAST(t.hours_scaled_2 AS TEXT) AS hours,t.id FROM pay_timesheet_t13 t JOIN seam_attendance_inbox i ON t.org_id=i.org_id AND i.id=t.inbox_id WHERE t.org_id=$1 AND t.employment_id=$2 AND t.direction_id=$3 AND i.period_month=$4 AND NOT EXISTS (
        SELECT 1 FROM seam_attendance_inbox newer WHERE newer.org_id=i.org_id AND newer.period_month=i.period_month
        AND newer.half_month_scope=i.half_month_scope AND newer.mode=i.mode AND newer.outcome='APPLIED' AND newer.revision_no>i.revision_no)
        ORDER BY i.received_at_utc_ms,i.revision_no,t.id",bind![org,eid,dir,economic.as_str()]).await?;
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
        super::tranche::lite_schedule(repo, s, &history, &mut schedule, &mut effective).await?;
    }
    let revisions=repo.data().rows("SELECT q.id,q.corrected_shifts_jcs,i.half_month_scope FROM pay_retro_recalc_queue q JOIN seam_attendance_inbox i ON i.org_id=q.org_id AND i.id=q.inbox_id WHERE q.org_id=$1 AND q.employment_id=$2 AND q.direction_id=$3 AND q.affected_period_month=$4 AND (q.status='PROCESSED_IN_OPEN_PERIOD' OR q.id=$5) ORDER BY q.trigger_revision_no,q.created_at_utc_ms,q.id",bind![org,eid,dir,economic.as_str(),source.as_str()]).await?;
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
    let supplements = super::tranche::supplements(s)?;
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
        resolve(repo.mutate(PayrollRepoMutation::InsertPayRegisterRow(row), now)).await?;
        ids.push(id);
    }
    let mut days: BTreeMap<_, Vec<Value>> =
        schedule.iter().map(|(day, _)| (*day, vec![])).collect();
    for old in repo.data().rows("SELECT work_date FROM pay_time_claim_day WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 AND substr(work_date,1,7)=$4",bind![org,eid,dir,economic.as_str()]).await?{
        days.entry(old["work_date"].parse().map_err(invalid)?).or_default();
    }
    for (owner, displaced) in owners {
        days.entry(owner.shift.0).or_default().push(json!({"source":owner.source,"kind":owner.kind,"start":owner.shift.1.start,"end":owner.shift.1.end,"displaced":displaced}));
    }
    for (day, intervals) in days {
        repo.data().execute("INSERT INTO pay_time_claim_day(org_id,id,employment_id,direction_id,work_date,revision_id,intervals_jcs) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(org_id,employment_id,work_date) DO UPDATE SET revision_id=excluded.revision_id,intervals_jcs=excluded.intervals_jcs",
          bind![org,PrefixedUlid::generate("clm").map_err(invalid)?.to_string(),eid,dir,day.to_string(),source.as_str(),canonicalize_jcs_string(&intervals).map_err(invalid)?]).await?;
    }
    let digest = hex::encode(plan.pack_sha256);
    let result = canonicalize_jcs_string(
        &json!({"revisionId":source,"registerIds":ids,"packSha256":digest}),
    )
    .map_err(invalid)?;
    let hash = repo.req_hash.clone();
    repo.data().execute("INSERT INTO pay_revision_result(org_id,id,employment_id,direction_id,request_sha256,pack_sha256,result_jcs) VALUES($1,$2,$3,$4,$5,$6,$7)",bind![org,source.as_str(),eid,dir,hash,digest,result.as_str()]).await?;
    if repo.data().execute("UPDATE pay_retro_recalc_queue SET status='PROCESSED_IN_OPEN_PERIOD' WHERE org_id=$1 AND id=$2 AND status='PENDING_ZUP_RETRO'",bind![org,source.as_str()]).await?!=1{return Err(conflict("revision no longer pending"));}
    Ok(result)
}
