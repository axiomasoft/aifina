//! Dated payroll policy, identity and T-13 projections on the admitted connection.
use super::{attendance::*, identity};
use aifina_bridges::sibling::{
    Placement,
    attendance::{AttendanceBatch, Payload, Shift},
    deal::invalid,
    denied,
};
use aifina_config_payroll::payroll_attendance::PayrollAccount;
use aifina_core::{
    BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    domain::temporal::TemporalSlice,
};
use aifina_docs::storage::batch::value_batches;
use aifina_ledger::domain::coa::BookScope;
use aifina_tax::ports::{Param, TaxStorePort};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn placement(ctx: &TenantCtx) -> Placement {
    Placement {
        external_system: super::external_system(),
        org_id: ctx.org_id.clone(),
        tenant_id: ctx.tenant_id.clone(),
        account_id: String::new(),
        company_id: String::new(),
        principals: Vec::new(),
    }
}

fn unresolved() -> ProblemDetails {
    invalid("unresolved dated attendance identity")
}

fn link_row(r: &BTreeMap<String, String>) -> Result<identity::LinkRow> {
    let optional_time = |col: &str| r.get(col).map(|v| v.parse()).transpose().map_err(invalid);
    Ok((
        r.get("id").ok_or_else(unresolved)?.clone(),
        r["external_id"].clone(),
        r["internal_id"].clone(),
        r["start"].parse().map_err(invalid)?,
        optional_time("stop")?,
        r.get("alias").cloned(),
        optional_time("merged")?,
    ))
}

async fn identity(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    kind: &str,
    key: &str,
    date: BusinessDate,
) -> Result<PrefixedUlid> {
    let at = date.to_utc_midnight_ms().map_err(invalid)?;
    let sql = format!(
        "WITH links(id,external_id,internal_id,start,stop,alias,merged) AS ({}) SELECT id,external_id,internal_id,CAST(start AS TEXT) AS start,CAST(stop AS TEXT) AS stop,alias,CAST(merged AS TEXT) AS merged FROM links",
        identity::LINK_SQL
    );
    let scope = placement(ctx);
    let args = bind![
        ctx.org_id.as_str(),
        kind,
        key,
        at,
        scope.external_system.as_str(),
        ctx.tenant_id.as_str()
    ];
    let links = db
        .rows(&sql, args)
        .await?
        .iter()
        .map(link_row)
        .collect::<Result<_>>()?;
    identity::resolve(&scope, links, kind, key, at).map_err(|_| unresolved())
}
fn visible(ctx: &TenantCtx, dir: &str, secret: bool) -> Result<()> {
    if (ctx.visible_direction_ids == "*" || ctx.visible_direction_ids.split(',').any(|d| d == dir))
        && (!secret || ctx.read_sensitive)
    {
        Ok(())
    } else {
        Err(denied())
    }
}
/// Resolve the organization's effective book and payroll role mapping.
pub async fn account(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    book: BookScope,
    dir: Option<&str>,
    role: &str,
    slice: TemporalSlice,
) -> Result<PayrollAccount> {
    let rows=db.rows("SELECT policy_jcs FROM fin_statutory_policy_version WHERE org_id=$1 AND valid_from<=$2 AND recorded_at<=$3 ORDER BY valid_from DESC,recorded_at DESC,id DESC LIMIT 1",bind![ctx.org_id.as_str(),slice.valid_on.to_string(),slice.known_at_ms]).await?;
    let policy: Value = serde_json::from_str(
        &rows
            .first()
            .ok_or_else(|| invalid("missing payroll policy"))?["policy_jcs"],
    )
    .map_err(invalid)?;
    let binding = &policy["payrollAccounts"][book.as_str()][role];
    let direction_id = if let Some(key) = dir {
        let id = identity(db, ctx, "direction", key, slice.valid_on).await?;
        visible(ctx, id.as_str(), false)?;
        (role == "expense").then_some(id)
    } else {
        None
    };
    Ok(PayrollAccount {
        code: binding["code"]
            .as_str()
            .ok_or_else(|| invalid("missing payroll account role"))?
            .into(),
        article_id: binding["articleId"]
            .as_str()
            .map(PrefixedUlid::parse)
            .transpose()
            .map_err(invalid)?,
        direction_id,
    })
}
/// Select the precomputed window deadline published by the active signed RU pack.
pub async fn deadline(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    payout: BusinessDate,
    window: &str,
) -> Result<(PrefixedUlid, BusinessDate)> {
    let rows = db
        .rows(
            "SELECT pack_data_jcs FROM tax_pack_install
         WHERE tenant_id=$1 AND org_id=$2 AND status='ACTIVE' AND pack_code LIKE 'pack.ru.%'",
            bind![ctx.tenant_id.as_str(), ctx.org_id.as_str()],
        )
        .await?;
    let date = payout.inner();
    let key = format!("{}-{window}", date.year());
    let half = if date.day() <= 22 { "early" } else { "late" };
    let period = format!("{:04}-{:02}-{half}", date.year(), date.month());
    let mut found = None;
    for row in rows {
        let raw = &row["pack_data_jcs"];
        aifina_core::scan_json_strict(raw.as_bytes()).map_err(invalid)?;
        let pack: Value = serde_json::from_str(raw).map_err(invalid)?;
        let catalog = &pack["catalog_attrs"];
        let Some(rule) = catalog["payroll_deadlines"].get(&key) else {
            continue;
        };
        if found.is_some() {
            return Err(invalid("ambiguous payroll deadline"));
        }
        let version = PrefixedUlid::parse_with_prefix(
            "tax",
            rule["rule_version_id"]
                .as_str()
                .ok_or_else(|| invalid("missing deadline rule version"))?,
        )
        .map_err(invalid)?;
        let due = BusinessDate::parse(
            rule["due_on"]
                .as_str()
                .ok_or_else(|| invalid("missing payout deadline"))?,
        )
        .map_err(invalid)?;
        // Use the same signed payment schedule as cash withholding, including December.
        let schedule = &catalog["payroll_ens_windows"][&period];
        if schedule["code"] != window
            || schedule["payment_due"] != rule["due_on"]
            || due.inner().year() != date.year()
        {
            return Err(invalid(
                "payout deadline disagrees with active payment schedule",
            ));
        }
        found = Some((version, due));
    }
    let (version, due) = found.ok_or_else(|| invalid("missing active payout deadline"))?;
    let calendar = include_str!("../../../sql/payroll/calendar_day.sql")
        .replace("?1", "$1")
        .replace("?2", "$2");
    let sql = format!(
        "SELECT 'working' AS recognized WHERE ({calendar}
        AND c.year=$3 AND c.valid_from <= $2 AND (c.valid_to IS NULL OR c.valid_to > $2))"
    );
    if db
        .rows(
            &sql,
            bind![ctx.org_id.as_str(), due.to_string(), i64::from(date.year())],
        )
        .await?
        .len()
        != 1
    {
        return Err(invalid("payout deadline requires one working calendar day"));
    }
    Ok((version, due))
}

async fn employment_rows(
    db: &mut impl TaxStorePort,
    scope: &Placement,
    shifts: &[Shift],
) -> Result<Vec<BTreeMap<String, String>>> {
    // The caller reports an unrepresentable midnight in input order, after the valid prefix.
    let requests = (0_i64..)
        .zip(shifts)
        .map_while(|(ordinal, s)| {
            let at = s.work_date.to_utc_midnight_ms().ok()?;
            Some(Ok([
                ordinal.into(),
                s.employment_ext_ref.as_str().into(),
                at.into(),
                s.work_date.to_string().into(),
            ]))
        })
        .fuse();
    let mut rows = Vec::with_capacity(shifts.len());
    for batch in value_batches(requests) {
        let (values, mut args) = batch?;
        // Four binds per shift leave three of the shared 999 parameters for the placement.
        let sql = format!(concat!(
            "WITH shifts(ordinal,external,instant,work_date) AS (VALUES {values}), scope AS (
                SELECT s.*, ${org} AS org, ${tenant} AS tenant, ${system} AS system, 'employment' AS kind
                FROM shifts s), ",
            include_str!("../../../sql/queries/sibling_identity_candidates.sql"),
            include_str!("../../../sql/payroll/attendance_employment.sql")
        ), values=values, org=args.len()+1, tenant=args.len()+2, system=args.len()+3);
        args.extend(bind![
            scope.org_id.as_str(),
            scope.tenant_id.as_str(),
            scope.external_system.as_str()
        ]);
        rows.extend(db.rows(&sql, args).await?);
    }
    Ok(rows)
}

async fn insert_rows(
    db: &mut impl TaxStorePort,
    insert: &str,
    rows: impl Iterator<Item = Result<[Param; 10]>>,
) -> Result<()> {
    for batch in value_batches(rows) {
        let (values, args) = batch?;
        db.execute(&format!("{insert} VALUES {values}"), args)
            .await?;
    }
    Ok(())
}

/// Write versioned rows or personal retro inputs. The latest applied inbox selects the open snapshot.
pub(super) async fn timesheet(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    batch: &AttendanceBatch,
    inbox: &str,
    prior: Option<&BTreeMap<String, String>>,
    closed: bool,
    now: i64,
) -> Result<String> {
    let Payload::Timesheet(shifts) = &batch.payload else {
        return Err(invalid("expected T-13 shifts"));
    };
    let org = ctx.org_id.as_str();
    let mut people = BTreeMap::new();
    if let Some(prior) = prior {
        let rows=db.rows("SELECT DISTINCT employment_id,direction_id,CASE WHEN is_sensitive THEN '1' ELSE '0' END AS secret FROM pay_timesheet_t13 WHERE org_id=$1 AND inbox_id=$2 UNION SELECT employment_id,direction_id,CASE WHEN is_sensitive THEN '1' ELSE '0' END FROM pay_retro_recalc_queue WHERE org_id=$1 AND inbox_id=$2",bind![org,prior["id"].as_str()]).await?;
        for r in rows {
            let secret = r["secret"] == "1";
            visible(ctx, &r["direction_id"], secret)?;
            people.insert(
                r["employment_id"].clone(),
                (r["direction_id"].clone(), secret, Vec::new()),
            );
        }
        let stored: Value = serde_json::from_str(&prior["result_json"]).map_err(invalid)?;
        if stored["snapshotRef"] != reference(&people)? {
            return Err(denied());
        }
        if !closed {
            people.clear();
        }
    }
    let mut dates = std::collections::BTreeSet::new();
    let scope = placement(ctx);
    for chunk in shifts.chunks(500) {
        let mut rows = employment_rows(db, &scope, chunk).await?.into_iter();
        let mut writes = Vec::new();
        let validated = chunk.iter().try_for_each(|s| -> Result<()> {
            let at = s.work_date.to_utc_midnight_ms().map_err(invalid)?;
            let row = rows.next().ok_or_else(unresolved)?;
            let emp = identity::resolve(
                &scope,
                vec![link_row(&row)?],
                "employment",
                &s.employment_ext_ref,
                at,
            )
            .map_err(|_| unresolved())?
            .to_string();
            if !dates.insert((emp.clone(), s.work_date)) {
                return Err(invalid("duplicate attendance day"));
            }
            let dir = row.get("direction_id").ok_or_else(|| {
                // A resolved identity may have its employment hidden by tenant RLS.
                // Only unrestricted readers can distinguish an inactive employment.
                if ctx.visible_direction_ids == "*" && ctx.read_sensitive {
                    invalid("employment inactive on work date")
                } else {
                    denied()
                }
            })?;
            let secret = row["secret"] == "1";
            visible(ctx, dir, secret)?;
            let person = people
                .entry(emp.clone())
                .or_insert_with(|| (dir.clone(), secret, Vec::new()));
            person.0.clone_from(dir);
            person.1 |= secret;
            if closed {
                person.2.push(
                    json!({"workDate":s.work_date,"code":s.code,"hoursScaled2":s.hours_scaled2}),
                );
            } else {
                writes.push([
                    org.into(),
                    new_id()?.into(),
                    inbox.into(),
                    emp.into(),
                    dir.as_str().into(),
                    Param::Bool(secret),
                    s.work_date.to_string().into(),
                    batch.revision_no.into(),
                    s.code.as_str().into(),
                    s.hours_scaled2.into(),
                ]);
            }
            Ok(())
        });
        // An earlier accepted shift can still fail a database constraint before a later input error.
        insert_rows(db, "INSERT INTO pay_timesheet_t13(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,work_date,revision_no,code,hours_scaled_2)", writes.into_iter().map(Ok)).await?;
        validated?;
    }
    let snapshot = reference(&people)?;
    if closed {
        let queue = people.into_iter().map(|(emp, (dir, secret, rows))| {
            Ok([
                org.into(),
                new_id()?.into(),
                inbox.into(),
                emp.into(),
                dir.into(),
                Param::Bool(secret),
                batch.period_month.as_str().into(),
                batch.revision_no.into(),
                canonicalize_jcs_string(&rows).map_err(invalid)?.into(),
                now.into(),
            ])
        });
        insert_rows(db, "INSERT INTO pay_retro_recalc_queue(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,affected_period_month,trigger_revision_no,corrected_shifts_jcs,created_at_utc_ms)", queue).await?;
    }
    Ok(snapshot)
}
fn reference<T>(people: &BTreeMap<String, T>) -> Result<String> {
    aifina_core::jcs_sha256_hex(&people.keys().collect::<Vec<_>>()).map_err(invalid)
}
