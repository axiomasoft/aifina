//! PostgreSQL 19 named-column `SemanticQuery` readers for HR & payroll views,
//! including sticky fiscal-year `k >= 3` / `<= 50%` dominance aggregation and fail-closed `AuditReadObligation`.

use std::collections::BTreeMap;

use aifina_authz::{PayrollAccrualInput, StickyPayrollRouter};
use aifina_core::{CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};

use super::db_err;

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
                " = $2 ORDER BY ",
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

async fn list_rows(
    conn: &mut PgConnection,
    (all, filtered): (&'static str, &'static str),
    org: &str,
    filter: Option<&str>,
) -> Result<Vec<sqlx::postgres::PgRow>, ProblemDetails> {
    let query = match filter {
        Some(value) => sqlx::query(filtered).bind(org).bind(value),
        None => sqlx::query(all).bind(org),
    };
    query.fetch_all(conn).await.map_err(db_err)
}

fn dir_allowed(ctx: &TenantCtx, dir: Option<&str>) -> bool {
    if ctx.visible_direction_ids == "*" {
        return true;
    }
    dir.is_some_and(|d| ctx.visible_direction_ids.split(',').any(|s| s.trim() == d))
}

async fn load_org_currency(
    conn: &mut PgConnection,
    org: &str,
) -> Result<CurrencyCode, ProblemDetails> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT functional_currency FROM public.core_organization WHERE id=$1")
            .bind(org)
            .fetch_optional(&mut *conn)
            .await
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

/// Executes a registered HR / payroll query via [`PlacementRouter`] (primary RW TX for fail-closed
/// `hr.pii_vault.reveal` audit writes; consistent read TX for all other payroll views).
pub async fn execute_routed_query(
    router: &crate::PlacementRouter,
    ctx: &TenantCtx,
    view_key: &str,
    filters: &Value,
    explicit_lsn: Option<&str>,
    wait_timeout_ms: u32,
) -> Result<QueryPage, ProblemDetails> {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    if matches!(view_key, "hr.pii_vault.reveal" | "payroll.register.read") {
        let route = router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let prologue = crate::TenantPrologueCtx::from_tenant_ctx(
            ctx,
            route.placement_epoch,
            &ctx.visible_direction_ids,
            ctx.read_sensitive,
            crate::cqrs_adapters::current_pg_sandbox_mode(),
        )
        .map_err(|e| e.to_problem_details())?;
        let mut tx =
            crate::TenantTx::begin(&route.rw_pool, crate::TenantTxPrologue::write(prologue))
                .await
                .map_err(|e| e.to_problem_details())?;
        let page = query(tx.conn(), ctx, view_key, filters, now_ms).await?;
        tx.commit().await.map_err(|e| e.to_problem_details())?;
        return Ok(page);
    }
    let (ctx_c, vk, flt) = (ctx.clone(), view_key.to_owned(), filters.clone());
    let (page, _) = router
        .execute_consistent_read(
            ctx,
            &ctx.visible_direction_ids,
            ctx.read_sensitive,
            explicit_lsn,
            wait_timeout_ms,
            move |tx| {
                let (c, k, f) = (ctx_c.clone(), vk.clone(), flt.clone());
                Box::pin(async move {
                    query(tx.conn(), &c, &k, &f, now_ms)
                        .await
                        .map_err(crate::PgStoreError::Metadata)
                })
            },
        )
        .await
        .map_err(|e| e.to_problem_details())?;
    Ok(page)
}

pub use aifina_ports::ports::payroll::query_ability;

/// Executes an HR / payroll `SemanticQuery` on the tenant-scoped PG connection.
pub async fn query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
    now_ms: i64,
) -> Result<QueryPage, ProblemDetails> {
    if aifina_migration::opening::view(key) {
        return crate::adapters::onec_import::query(conn, ctx, key, filters).await;
    }
    if crate::adapters::tax::query_ability(key).is_some() {
        return crate::adapters::tax::query(conn, ctx, key, filters, now_ms).await;
    }
    if crate::adapters::ru_vat::query_ability(key).is_some() {
        return crate::adapters::ru_vat::query(conn, ctx, key, filters).await;
    }
    if crate::adapters::ru_regimes::query_ability(key).is_some() {
        return crate::adapters::ru_regimes::query(conn, ctx, key, filters).await;
    }
    let org = ctx.org_id.as_str();
    let data = match key {
        "hr.person.read" => {
            let pid = filters.get("personId").and_then(Value::as_str);
            let rows = list_rows(conn, PERSONS, org, pid).await?;
            let items: Vec<Value> = rows
                .iter()
                .map(|r| {
                    Ok(json!({
                        "id": r.try_get::<String, _>("id").map_err(db_err)?,
                        "hrPiiVaultId": r.try_get::<String, _>("hr_pii_vault_id").map_err(db_err)?,
                        "snilsBlindIdx": r.try_get::<String, _>("snils_blind_idx").map_err(db_err)?,
                        "innBlindIdx": r.try_get::<Option<String>, _>("inn_blind_idx").map_err(db_err)?,
                        "taxResidencyKind": r.try_get::<String, _>("tax_residency_kind").map_err(db_err)?,
                        "isEioDirector": r.try_get::<bool, _>("is_eio_director").map_err(db_err)?,
                    }))
                })
                .collect::<Result<_, ProblemDetails>>()?;
            json!({ "persons": items })
        }
        "hr.employment.list" => {
            let pid = filters.get("personId").and_then(Value::as_str);
            let rows = list_rows(conn, EMPLOYMENTS, org, pid).await?;
            let mut items = Vec::with_capacity(rows.len());
            for r in &rows {
                let d: String = r.try_get("direction_id").map_err(db_err)?;
                if !dir_allowed(ctx, Some(&d)) {
                    continue;
                }
                items.push(json!({
                    "id": r.try_get::<String, _>("id").map_err(db_err)?,
                    "personId": r.try_get::<String, _>("person_id").map_err(db_err)?,
                    "staffingSlotId": r.try_get::<Option<String>, _>("staffing_slot_id").map_err(db_err)?,
                    "directionId": d,
                    "employmentKind": r.try_get::<String, _>("employment_kind").map_err(db_err)?,
                    "fteFractionBps": r.try_get::<i64, _>("fte_fraction_bps").map_err(db_err)?,
                    "isExecutiveSecret": r.try_get::<bool, _>("is_executive_secret").map_err(db_err)?,
                    "hiredOn": r.try_get::<String, _>("hired_on").map_err(db_err)?,
                    "terminatedOn": r.try_get::<Option<String>, _>("terminated_on").map_err(db_err)?,
                }));
            }
            json!({ "employments": items })
        }
        "hr.efs1.outbox" => {
            let eid = filters.get("employmentId").and_then(Value::as_str);
            let rows = list_rows(conn, EFS1_OUTBOX, org, eid).await?;
            let mut items = Vec::new();
            for r in &rows {
                let d: String = r.try_get("direction_id").map_err(db_err)?;
                if !dir_allowed(ctx, Some(&d)) {
                    continue;
                }
                items.push(json!({
                    "id": r.try_get::<String, _>("id").map_err(db_err)?,
                    "employmentId": r.try_get::<String, _>("employment_id").map_err(db_err)?,
                    "signedEventId": r.try_get::<String, _>("signed_event_id").map_err(db_err)?,
                    "eventCode": r.try_get::<String, _>("event_code").map_err(db_err)?,
                    "gphTraumaInsured": r.try_get::<bool, _>("gph_trauma_insured").map_err(db_err)?,
                    "eventDate": r.try_get::<String, _>("event_date").map_err(db_err)?,
                    "statutoryDeadlineTs": r.try_get::<i64, _>("statutory_deadline_ts").map_err(db_err)?,
                    "status": r.try_get::<String, _>("status").map_err(db_err)?,
                    "xmlVaulterRef": r.try_get::<Option<String>, _>("xml_vaulter_ref").map_err(db_err)?,
                }));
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
            let cur = load_org_currency(conn, org).await?;
            let month = filters.get("inPeriodMonth").and_then(Value::as_str);
            let person_flt = filters.get("personId").and_then(Value::as_str);
            let rows = list_rows(conn, REGISTER, org, month).await?;
            let mut items = Vec::with_capacity(rows.len());
            for r in &rows {
                let d: Option<String> = r.try_get("direction_id").map_err(db_err)?;
                let pid: String = r.try_get("person_id").map_err(db_err)?;
                if !dir_allowed(ctx, d.as_deref()) || person_flt.is_some_and(|f| f != pid) {
                    continue;
                }
                let eid: String = r.try_get("employment_id").map_err(db_err)?;
                let is_exec: bool = sqlx::query_scalar(
                    "SELECT is_executive_secret FROM public.hr_employment WHERE org_id=$1 AND id=$2",
                )
                .bind(org)
                .bind(&eid)
                .fetch_optional(&mut *conn)
                .await
                .map_err(db_err)?
                .unwrap_or(false);
                if is_exec
                    && !matches!(ctx.active_role_id.as_str(), "owner" | "standalone_owner")
                    && person_flt != Some(pid.as_str())
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.authz.executive_scope_denied",
                        "executive payroll register detail requires explicit resource permission",
                    )
                    .with_status(403));
                }
                let amt: i64 = r.try_get("amount_minor").map_err(db_err)?;
                items.push(json!({
                    "id": r.try_get::<String, _>("id").map_err(db_err)?,
                    "personId": pid,
                    "employmentId": eid,
                    "directionId": d,
                    "inPeriodMonth": r.try_get::<String, _>("in_period_month").map_err(db_err)?,
                    "forPeriodMonth": r.try_get::<String, _>("for_period_month").map_err(db_err)?,
                    "componentCode": r.try_get::<String, _>("component_code").map_err(db_err)?,
                    "amount": { "currency": cur.as_str(), "minor": amt.to_string() },
                    "isSensitiveEntry": r.try_get::<bool, _>("is_sensitive_entry").map_err(db_err)?,
                    "sourceImportKey": r.try_get::<Option<String>, _>("source_import_key").map_err(db_err)?,
                    "sourceImportDigest": r.try_get::<Option<String>, _>("source_import_digest").map_err(db_err)?,
                    "postedEntryId": r.try_get::<Option<String>, _>("posted_entry_id").map_err(db_err)?,
                }));
            }
            let audit_id = PrefixedUlid::generate("aud").map_err(db_err)?;
            let res_id = person_flt.or(month).unwrap_or("*");
            let row_cnt = i64::try_from(items.len()).map_err(db_err)?;
            sqlx::query(
                "INSERT INTO public.authz_read_audit \
                 (id,org_id,created_at,version,user_id,actor_kind,initiator_user_id,\
                  resource_type,resource_id,sensitivity,occurred_at,channel,row_count) \
                 VALUES ($1,$2,$3,1,$4,$5,NULL,'pay_calc_register',$6,'SENSITIVE_HR_PAYROLL',$3,'semantic_query',$7)",
            )
            .bind(audit_id.as_str()).bind(org).bind(now_ms)
            .bind(ctx.actor_id.as_str()).bind(format!("{:?}", ctx.actor_kind)).bind(res_id).bind(row_cnt)
            .execute(&mut *conn).await.map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.authz.audit_read_obligation_failed",
                    format!("fail-closed audit insert failed: {e}"),
                )
                .with_status(503)
            })?;
            json!({ "auditId": audit_id.as_str(), "rows": items })
        }
        "payroll.summary.read" => {
            let cur = load_org_currency(conn, org).await?;
            let month = filters
                .get("inPeriodMonth")
                .and_then(Value::as_str)
                .ok_or_else(|| db_err("missing inPeriodMonth"))?;
            let fy: i32 = month
                .get(..4)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| db_err("invalid inPeriodMonth"))?;
            let year_prefix = format!("{fy:04}-%");
            let rows = sqlx::query(
                "SELECT r.in_period_month, r.direction_id, r.person_id, r.amount_minor, e.is_executive_secret \
                 FROM public.pay_calc_register r \
                 JOIN public.hr_employment e ON e.org_id=r.org_id AND e.id=r.employment_id \
                 WHERE r.org_id=$1 AND r.in_period_month LIKE $2 AND r.in_period_month <= $3 \
                 ORDER BY r.in_period_month, r.id",
            )
            .bind(org).bind(&year_prefix).bind(month)
            .fetch_all(&mut *conn).await.map_err(db_err)?;
            let mut by_month: BTreeMap<String, Vec<PayrollAccrualInput>> = BTreeMap::new();
            for r in &rows {
                let d: Option<String> = r.try_get("direction_id").map_err(db_err)?;
                if !dir_allowed(ctx, d.as_deref()) {
                    continue;
                }
                let m: String = r.try_get("in_period_month").map_err(db_err)?;
                by_month.entry(m).or_default().push(PayrollAccrualInput {
                    org_id: ctx.org_id.clone(),
                    fiscal_year: fy,
                    direction_id: d,
                    cost_account: "20.01".into(),
                    person_id: r.try_get("person_id").map_err(db_err)?,
                    gross_minor: r.try_get("amount_minor").map_err(db_err)?,
                    is_executive_secret: r.try_get("is_executive_secret").map_err(db_err)?,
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
            // Fail-closed AuditReadObligation BEFORE returning vault data!
            sqlx::query(
                "INSERT INTO public.authz_read_audit \
                 (id,org_id,created_at,version,user_id,actor_kind,initiator_user_id,\
                  resource_type,resource_id,sensitivity,occurred_at,channel,row_count) \
                 VALUES ($1,$2,$3,1,$4,$5,NULL,'hr_pii_vault',$6,'SENSITIVE_HR_PAYROLL',$3,'semantic_query',1)",
            )
            .bind(audit_id.as_str()).bind(org).bind(now_ms)
            .bind(ctx.actor_id.as_str()).bind(format!("{:?}", ctx.actor_kind)).bind(vid)
            .execute(&mut *conn).await.map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.authz.audit_read_obligation_failed",
                    format!("fail-closed audit insert failed: {e}"),
                )
                .with_status(503)
            })?;
            let row = sqlx::query(
                "SELECT id,subject_id,snils_hmac_sha256_hex,inn_hmac_sha256_hex,\
                        octet_length(operational_pii_ciphertext) AS op_len,\
                        octet_length(statutory_archive_ciphertext) AS stat_len,archive_lock_state \
                 FROM public.hr_pii_vault WHERE org_id=$1 AND id=$2",
            )
            .bind(org)
            .bind(vid)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db_err)?;
            let Some(r) = row else {
                return Err(ProblemDetails::from_code(
                    "aifina.payroll.vault_not_found",
                    "not found",
                )
                .with_status(404));
            };
            let state: String = r.try_get("archive_lock_state").map_err(db_err)?;
            let op_len: Option<i32> = r.try_get("op_len").map_err(db_err)?;
            if state != "ACTIVE_HR" || op_len.is_none() {
                return Err(ProblemDetails::from_code(
                    "aifina.pii_vault.operational_closed",
                    "HR operational PII access is closed; use pii.statutory_archive.read",
                )
                .with_status(403));
            }
            json!({
                "auditId": audit_id.as_str(),
                "id": r.try_get::<String, _>("id").map_err(db_err)?,
                "subjectId": r.try_get::<String, _>("subject_id").map_err(db_err)?,
                "snilsBlindIdx": r.try_get::<String, _>("snils_hmac_sha256_hex").map_err(db_err)?,
                "innBlindIdx": r.try_get::<Option<String>, _>("inn_hmac_sha256_hex").map_err(db_err)?,
                "operationalCiphertextLen": op_len,
                "statutoryCiphertextLen": r.try_get::<i32, _>("stat_len").map_err(db_err)?,
                "archiveLockState": state,
            })
        }
        other => return Err(db_err(format!("unknown payroll query `{other}`"))),
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
