//! SQLite 3.54+ STRICT named-column `SemanticQuery` readers for HR & payroll views,
//! enforcing explicit tenant/direction/sensitive filters, `StickyPayrollRouter`, and fail-closed `AuditReadObligation`.

use std::collections::BTreeMap;

use aifina_authz::{PayrollAccrualInput, StickyPayrollRouter};
use aifina_core::{CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::db_err;

#[cfg(test)]
mod tests;

macro_rules! list_sql {
    ($head:literal, $column:literal, $order:literal) => {
        (
            concat!(
                include_str!(concat!("../../../sql/payroll/", $head)),
                " ORDER BY ",
                $order
            ),
            concat!(
                include_str!(concat!("../../../sql/payroll/", $head)),
                " AND ",
                $column,
                " = ?2 ORDER BY ",
                $order
            ),
        )
    };
}

const PERSONS: (&str, &str) = list_sql!("persons_select.sql", "id", "created_at, id");
const EMPLOYMENTS: (&str, &str) = list_sql!("employments_select.sql", "person_id", "hired_on, id");
const EFS1_OUTBOX: (&str, &str) = list_sql!(
    "efs1_outbox_select.sql",
    "o.employment_id",
    "o.created_at, o.id"
);
const REGISTER: (&str, &str) =
    list_sql!("register_select.sql", "in_period_month", "created_at, id");

fn list_query<'a>(
    (all, filtered): (&'static str, &'static str),
    org: &'a str,
    filter: Option<&'a str>,
) -> (&'static str, impl rusqlite::Params + 'a) {
    let sql = if filter.is_some() { filtered } else { all };
    let args = rusqlite::params_from_iter(std::iter::once(org).chain(filter));
    (sql, args)
}

fn load_org_currency(conn: &Connection, org: &str) -> Result<CurrencyCode, ProblemDetails> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT functional_currency FROM core_organization WHERE id=?1",
            params![org],
            |r| r.get("functional_currency"),
        )
        .optional()
        .map_err(db_err)?;
    let s = raw.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.payroll.missing_org_currency",
            format!("organization `{org}` functional_currency not found"),
        )
        .with_status(422)
    })?;
    CurrencyCode::parse(&s).map_err(db_err)
}

pub use aifina_ports::ports::payroll::query_ability;

fn dir_allowed(ctx: &TenantCtx, dir: Option<&str>) -> bool {
    if ctx.visible_direction_ids == "*" {
        return true;
    }
    dir.is_some_and(|d| ctx.visible_direction_ids.split(',').any(|s| s.trim() == d))
}

/// Executes an HR / payroll `SemanticQuery` on the encrypted SQLite connection.
pub fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
    now_ms: i64,
) -> Result<QueryPage, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let data = match key {
        "hr.person.read" => {
            let pid = filters.get("personId").and_then(Value::as_str);
            let (sql, args) = list_query(PERSONS, org, pid);
            let mut stmt = conn.prepare(sql).map_err(db_err)?;
            let items: Vec<Value> = stmt
                .query_map(args, |r| {
                    Ok(json!({
                        "id": r.get::<_, String>("id")?,
                        "hrPiiVaultId": r.get::<_, String>("hr_pii_vault_id")?,
                        "snilsBlindIdx": r.get::<_, String>("snils_blind_idx")?,
                        "innBlindIdx": r.get::<_, Option<String>>("inn_blind_idx")?,
                        "taxResidencyKind": r.get::<_, String>("tax_residency_kind")?,
                        "isEioDirector": r.get::<_, i64>("is_eio_director")? != 0,
                    }))
                })
                .map_err(db_err)?
                .collect::<Result<_, _>>()
                .map_err(db_err)?;
            json!({ "persons": items })
        }
        "hr.employment.list" => {
            let pid = filters.get("personId").and_then(Value::as_str);
            let (sql, args) = list_query(EMPLOYMENTS, org, pid);
            let mut stmt = conn.prepare(sql).map_err(db_err)?;
            let mut items = Vec::new();
            let rows = stmt
                .query_map(args, |r| {
                    Ok((
                        r.get::<_, String>("direction_id")?,
                        json!({
                            "id": r.get::<_, String>("id")?,
                            "personId": r.get::<_, String>("person_id")?,
                            "staffingSlotId": r.get::<_, Option<String>>("staffing_slot_id")?,
                            "directionId": r.get::<_, String>("direction_id")?,
                            "employmentKind": r.get::<_, String>("employment_kind")?,
                            "fteFractionBps": r.get::<_, i64>("fte_fraction_bps")?,
                            "isExecutiveSecret": r.get::<_, i64>("is_executive_secret")? != 0,
                            "hiredOn": r.get::<_, String>("hired_on")?,
                            "terminatedOn": r.get::<_, Option<String>>("terminated_on")?,
                        }),
                    ))
                })
                .map_err(db_err)?;
            for row in rows {
                let (d, v) = row.map_err(db_err)?;
                if dir_allowed(ctx, Some(&d)) {
                    items.push(v);
                }
            }
            json!({ "employments": items })
        }
        "hr.efs1.outbox" => {
            let eid = filters.get("employmentId").and_then(Value::as_str);
            let (sql, args) = list_query(EFS1_OUTBOX, org, eid);
            let mut stmt = conn.prepare(sql).map_err(db_err)?;
            let mut items = Vec::new();
            let rows = stmt
                .query_map(args, |r| {
                    Ok((
                        r.get::<_, String>("direction_id")?,
                        json!({
                            "id": r.get::<_, String>("id")?,
                            "employmentId": r.get::<_, String>("employment_id")?,
                            "signedEventId": r.get::<_, String>("signed_event_id")?,
                            "eventCode": r.get::<_, String>("event_code")?,
                            "gphTraumaInsured": r.get::<_, i64>("gph_trauma_insured")? != 0,
                            "eventDate": r.get::<_, String>("event_date")?,
                            "statutoryDeadlineTs": r.get::<_, i64>("statutory_deadline_ts")?,
                            "status": r.get::<_, String>("status")?,
                            "xmlVaulterRef": r.get::<_, Option<String>>("xml_vaulter_ref")?,
                        }),
                    ))
                })
                .map_err(db_err)?;
            for row in rows {
                let (d, v) = row.map_err(db_err)?;
                if dir_allowed(ctx, Some(&d)) {
                    items.push(v);
                }
            }
            json!({ "events": items })
        }
        "payroll.register.read" => {
            if !ctx.read_sensitive
                || !matches!(
                    ctx.active_role_id.as_str(),
                    "owner" | "standalone_owner" | "hr_payroll" | "chief_accountant"
                )
            {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.sensitive_scope_denied",
                    "sensitive payroll register read denied",
                )
                .with_status(403));
            }
            let cur = load_org_currency(conn, org)?;
            let month = filters.get("inPeriodMonth").and_then(Value::as_str);
            let person_flt = filters.get("personId").and_then(Value::as_str);
            let (sql, args) = list_query(REGISTER, org, month);
            let mut stmt = conn.prepare(sql).map_err(db_err)?;
            let mut items = Vec::new();
            let rows = stmt
                .query_map(args, |r| {
                    let amt: i64 = r.get("amount_minor")?;
                    Ok((
                        r.get::<_, Option<String>>("direction_id")?,
                        r.get::<_, String>("person_id")?,
                        r.get::<_, String>("employment_id")?,
                        json!({
                            "id": r.get::<_, String>("id")?,
                            "personId": r.get::<_, String>("person_id")?,
                            "employmentId": r.get::<_, String>("employment_id")?,
                            "directionId": r.get::<_, Option<String>>("direction_id")?,
                            "inPeriodMonth": r.get::<_, String>("in_period_month")?,
                            "forPeriodMonth": r.get::<_, String>("for_period_month")?,
                            "componentCode": r.get::<_, String>("component_code")?,
                            "amount": { "currency": cur.as_str(), "minor": amt.to_string() },
                            "isSensitiveEntry": r.get::<_, i64>("is_sensitive_entry")? != 0,
                            "sourceImportKey": r.get::<_, Option<String>>("source_import_key")?,
                            "sourceImportDigest": r.get::<_, Option<String>>("source_import_digest")?,
                            "postedEntryId": r.get::<_, Option<String>>("posted_entry_id")?,
                        }),
                    ))
                })
                .map_err(db_err)?;
            for row in rows {
                let (d, pid, eid, v) = row.map_err(db_err)?;
                if !dir_allowed(ctx, d.as_deref()) || person_flt.is_some_and(|f| f != pid) {
                    continue;
                }
                let is_exec: i64 = conn
                    .query_row(
                        "SELECT is_executive_secret FROM hr_employment WHERE org_id=?1 AND id=?2",
                        params![org, eid],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(db_err)?
                    .unwrap_or(0);
                if is_exec != 0
                    && !matches!(ctx.active_role_id.as_str(), "owner" | "standalone_owner")
                    && person_flt != Some(pid.as_str())
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.authz.executive_scope_denied",
                        "executive payroll register detail requires explicit resource permission",
                    )
                    .with_status(403));
                }
                items.push(v);
            }
            let audit_id = PrefixedUlid::generate("aud").map_err(db_err)?;
            let res_id = person_flt.or(month).unwrap_or("*");
            let row_cnt = i64::try_from(items.len()).map_err(db_err)?;
            conn.execute(
                "INSERT INTO authz_read_audit \
                 (id,org_id,created_at,version,user_id,actor_kind,initiator_user_id,\
                  resource_type,resource_id,sensitivity,occurred_at,channel,row_count) \
                 VALUES (?1,?2,?3,1,?4,?5,NULL,'pay_calc_register',?6,'SENSITIVE_HR_PAYROLL',?3,'semantic_query',?7)",
                params![audit_id.as_str(), org, now_ms, ctx.actor_id.as_str(), format!("{:?}", ctx.actor_kind), res_id, row_cnt],
            )
            .map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.authz.audit_read_obligation_failed",
                    format!("fail-closed audit insert failed: {e}"),
                )
                .with_status(503)
            })?;
            json!({ "auditId": audit_id.as_str(), "rows": items })
        }
        "payroll.summary.read" => {
            let cur = load_org_currency(conn, org)?;
            let month = filters
                .get("inPeriodMonth")
                .and_then(Value::as_str)
                .ok_or_else(|| db_err("missing inPeriodMonth"))?;
            let fy: i32 = month
                .get(..4)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| db_err("invalid inPeriodMonth"))?;
            let year_prefix = format!("{fy:04}-%");
            let mut stmt = conn
                .prepare(
                    "SELECT r.in_period_month, r.direction_id, r.person_id, r.amount_minor, e.is_executive_secret \
                     FROM pay_calc_register r \
                     JOIN hr_employment e ON e.org_id=r.org_id AND e.id=r.employment_id \
                     WHERE r.org_id=?1 AND r.in_period_month LIKE ?2 AND r.in_period_month <= ?3 \
                     ORDER BY r.in_period_month, r.id",
                )
                .map_err(db_err)?;
            let mut by_month: BTreeMap<String, Vec<PayrollAccrualInput>> = BTreeMap::new();
            let rows = stmt
                .query_map(params![org, year_prefix, month], |r| {
                    Ok((
                        r.get::<_, String>("in_period_month")?,
                        r.get::<_, Option<String>>("direction_id")?,
                        r.get::<_, String>("person_id")?,
                        r.get::<_, i64>("amount_minor")?,
                        r.get::<_, i64>("is_executive_secret")? != 0,
                    ))
                })
                .map_err(db_err)?;
            for row in rows {
                let (m, d, pid, amt, exec) = row.map_err(db_err)?;
                if !dir_allowed(ctx, d.as_deref()) {
                    continue;
                }
                by_month.entry(m).or_default().push(PayrollAccrualInput {
                    org_id: ctx.org_id.clone(),
                    fiscal_year: fy,
                    direction_id: d,
                    cost_account: "20.01".into(),
                    person_id: pid,
                    gross_minor: amt,
                    is_executive_secret: exec,
                });
            }
            let mut router = StickyPayrollRouter::default();
            let (mut buckets, mut ok) = (Vec::new(), true);
            for (m, batch) in by_month {
                let (b, allowed) = router.summary_for_egress(&batch);
                if m == month {
                    buckets = b;
                    ok = allowed;
                }
            }
            if !ctx.read_sensitive && !ok {
                return Err(ProblemDetails::from_code(
                    "aifina.payroll.summary_pool_identifiable",
                    "identifiable payroll summary pool",
                )
                .with_status(403));
            }
            let wire_buckets: Vec<Value> = buckets
                .into_iter()
                .map(|b| {
                    json!({
                        "directionId": b.direction_id,
                        "costAccount": b.cost_account,
                        "distinctPeople": b.distinct_people,
                        "totalGross": { "currency": cur.as_str(), "minor": b.total_gross_minor.to_string() },
                        "rolledUp": b.rolled_up,
                    })
                })
                .collect();
            json!({ "buckets": wire_buckets })
        }
        "hr.pii_vault.reveal" => {
            if !ctx.read_sensitive {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.sensitive_scope_denied",
                    "sensitive vault reveal denied",
                )
                .with_status(403));
            }
            let vid = filters
                .get("vaultId")
                .and_then(Value::as_str)
                .ok_or_else(|| db_err("missing vaultId"))?;
            let audit_id = PrefixedUlid::generate("aud").map_err(db_err)?;
            conn.execute(
                "INSERT INTO authz_read_audit \
                 (id,org_id,created_at,version,user_id,actor_kind,initiator_user_id,\
                  resource_type,resource_id,sensitivity,occurred_at,channel,row_count) \
                 VALUES (?1,?2,?3,1,?4,?5,NULL,'hr_pii_vault',?6,'SENSITIVE_HR_PAYROLL',?3,'semantic_query',1)",
                params![audit_id.as_str(), org, now_ms, ctx.actor_id.as_str(), format!("{:?}", ctx.actor_kind), vid],
            )
            .map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.authz.audit_read_obligation_failed",
                    format!("fail-closed audit insert failed: {e}"),
                )
                .with_status(503)
            })?;
            let row = conn
                .query_row(
                    "SELECT id,subject_id,snils_hmac_sha256_hex,inn_hmac_sha256_hex,\
                            length(operational_pii_ciphertext) AS op_len,\
                            length(statutory_archive_ciphertext) AS stat_len,archive_lock_state \
                     FROM hr_pii_vault WHERE org_id=?1 AND id=?2",
                    params![org, vid],
                    |r| {
                        Ok(json!({
                            "auditId": audit_id.as_str(),
                            "id": r.get::<_, String>("id")?,
                            "subjectId": r.get::<_, String>("subject_id")?,
                            "snilsBlindIdx": r.get::<_, String>("snils_hmac_sha256_hex")?,
                            "innBlindIdx": r.get::<_, Option<String>>("inn_hmac_sha256_hex")?,
                            "operationalCiphertextLen": r.get::<_, Option<i64>>("op_len")?,
                            "statutoryCiphertextLen": r.get::<_, i64>("stat_len")?,
                            "archiveLockState": r.get::<_, String>("archive_lock_state")?,
                        }))
                    },
                )
                .optional()
                .map_err(db_err)?;
            let Some(v) = row else {
                return Err(ProblemDetails::from_code(
                    "aifina.payroll.vault_not_found",
                    "not found",
                )
                .with_status(404));
            };
            let closed =
                v["archiveLockState"] != "ACTIVE_HR" || v["operationalCiphertextLen"].is_null();
            if closed {
                return Err(ProblemDetails::from_code(
                    "aifina.pii_vault.operational_closed",
                    "HR operational PII access is closed; use pii.statutory_archive.read",
                )
                .with_status(403));
            }
            v
        }
        other => return Err(db_err(format!("unknown payroll query `{other}`"))),
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
