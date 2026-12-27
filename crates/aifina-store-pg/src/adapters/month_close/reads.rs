//! PostgreSQL 19 named-column `SemanticQuery` readers for month-close preflight, runs, VAT 170, and PBU 18.
//! All external monetary fields strictly emit L0 wire objects `{ "currency": "...", "minor": "..." }`.

use aifina_core::{ProblemDetails, TenantCtx, WireMoney};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
use aifina_ledger::domain::month_close::period_end_date;
use aifina_ledger::domain::month_close::precheck::PrecheckAuditEngine;
use aifina_ledger::ports::month_close::MonthCloseInputs;
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};

use super::db_err;
use super::ledger_facts::load_live_precheck_facts;
use super::policy_loader::{end_epoch_ms, load_org_currency, resolve_policy_from_pack};
use super::run_snapshot::{can_read_full_close_detail, close_detail_forbidden, has_history_tables};

/// Dispatches a month-close `SemanticQuery` reader inside the caller's RLS-scoped PG19 transaction.
pub async fn query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    q: MonthCloseQuery,
) -> Result<Value, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let copilot = matches!(q, MonthCloseQuery::Copilot { .. });
    if copilot && (ctx.visible_direction_ids != "*" || !ctx.read_sensitive) {
        return Err(aifina_analytics::adapters::reports::partial_error());
    }
    let cur = load_org_currency(conn, org).await?;
    match q {
        MonthCloseQuery::Preflight {
            book_code,
            posting_period,
        }
        | MonthCloseQuery::Copilot {
            book_code,
            posting_period,
        } => {
            let end = period_end_date(&posting_period)?;
            let policy = if copilot {
                None
            } else {
                Some(resolve_policy_from_pack(conn, org, book_code, end).await?)
            };
            let inp_key = format!(
                "ledger.month_close_inputs.{}.{posting_period}",
                book_code.as_str()
            );
            let sd_raw: Option<String> = sqlx::query_scalar(
                "SELECT value FROM public.org_setting WHERE org_id=$1 AND key=$2",
            )
            .bind(org)
            .bind(&inp_key)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db_err)?;
            let sd_str = sd_raw.ok_or_else(|| {
                ProblemDetails::from_code(
                    if copilot {
                        "aifina.copilot.invalid_month_close_inputs"
                    } else {
                        "aifina.ledger.missing_close_inputs"
                    },
                    format!(
                        "month-close inputs missing for {}/{posting_period}",
                        book_code.as_str()
                    ),
                )
                .with_status(422)
            })?;
            let sd = serde_json::from_str::<MonthCloseInputs>(&sd_str)
                .map_err(db_err)?
                .into_minor_units(cur)?;
            let live = load_live_precheck_facts(
                conn,
                org,
                book_code,
                &posting_period,
                end_epoch_ms(end)?,
                cur,
            )
            .await?;
            let Some(pol) = policy else {
                use aifina_analytics::adapters::month_close as copilot;
                let digest = copilot::schedule(&sd)?.pack_sha256.as_str();
                let bytes: Option<Vec<u8>> = sqlx::query_scalar(copilot::PACK_SQL)
                    .bind(org)
                    .bind(ctx.tenant_id.as_str())
                    .bind(digest)
                    .bind(&inp_key)
                    .bind(&sd_str)
                    .fetch_optional(&mut *conn)
                    .await
                    .map_err(db_err)?;
                let report = copilot::findings_with_scope(
                    &posting_period,
                    org,
                    book_code.as_str(),
                    cur,
                    sd,
                    live,
                    bytes.as_deref(),
                    |archive| {
                        aifina_tax_host::atcp_archive::read_pack(archive).map(|pack| pack.files)
                    },
                )?;
                return serde_json::to_value(report).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.copilot.invalid_month_close_inputs",
                        e.to_string(),
                    )
                    .with_status(422)
                });
            };
            let rep = PrecheckAuditEngine::from_sources(
                &posting_period,
                end,
                pol.transit_max_business_days,
                &sd.precheck,
                live,
                &sd.assets,
            );
            serde_json::to_value(rep).map_err(db_err)
        }
        MonthCloseQuery::Runs {
            book_code,
            posting_period,
        } => {
            let has_history = has_history_tables(conn).await?;
            let full_access = can_read_full_close_detail(ctx);
            let sql = if has_history {
                "SELECT r.id,r.book_code,r.posting_period,r.is_year_reformation,r.license_admission_epoch,\
                        r.input_fingerprint,r.superseded_run_id,r.precheck_36_report_jcs,r.completed_stages_jcs,\
                        r.pbu18_rounded_terms_count,r.pbu18_identity_residual_minor,r.status,r.started_at,r.completed_at,\
                        COALESCE(a.origin_status, 'LEGACY_V1_UNKNOWN') AS origin_status,\
                        COALESCE(a.schema_version, 1) AS schema_version,\
                        a.actor_id,a.intent_key,a.permission_epoch,a.policy_version,a.period_lock_epoch,\
                        a.budget_version,a.currency_code,a.budget_variance_minor,a.readiness_snapshot_digest,\
                        a.outcome_kind,a.recorded_at_ms,(a.osv_snapshot_jcs IS NOT NULL) AS has_osv_snapshot \
                 FROM public.fin_month_close_run r \
                 LEFT JOIN public.fin_month_close_attempt_receipt a \
                   ON a.org_id=r.org_id AND a.close_run_id=r.id \
                 WHERE r.org_id=$1 AND r.book_code=$2 AND r.posting_period=$3 \
                 ORDER BY r.started_at ASC, r.id ASC"
            } else {
                "SELECT id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
                        input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
                        pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at \
                 FROM public.fin_month_close_run \
                 WHERE org_id=$1 AND book_code=$2 AND posting_period=$3 \
                 ORDER BY started_at ASC, id ASC"
            };
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(org)
                .bind(book_code.as_str())
                .bind(&posting_period)
                .fetch_all(&mut *conn)
                .await
                .map_err(db_err)?;
            let items: Vec<Value> = rows
                .iter()
                .map(|r| {
                    let res: i64 = r.try_get("pbu18_identity_residual_minor").map_err(db_err)?;
                    let mut item = json!({
                        "id": r.try_get::<String, _>("id").map_err(db_err)?,
                        "bookCode": r.try_get::<String, _>("book_code").map_err(db_err)?,
                        "postingPeriod": r.try_get::<String, _>("posting_period").map_err(db_err)?,
                        "isYearReformation": r.try_get::<bool, _>("is_year_reformation").map_err(db_err)?,
                        "licenseAdmissionEpoch": r.try_get::<i64, _>("license_admission_epoch").map_err(db_err)?,
                        "inputFingerprint": r.try_get::<String, _>("input_fingerprint").map_err(db_err)?,
                        "supersededRunId": r.try_get::<Option<String>, _>("superseded_run_id").map_err(db_err)?,
                        "precheckReportJcs": r.try_get::<String, _>("precheck_36_report_jcs").map_err(db_err)?,
                        "completedStagesJcs": r.try_get::<String, _>("completed_stages_jcs").map_err(db_err)?,
                        "pbu18RoundedTermsCount": r.try_get::<i64, _>("pbu18_rounded_terms_count").map_err(db_err)?,
                        "pbu18IdentityResidual": WireMoney::new(res, cur),
                        "status": r.try_get::<String, _>("status").map_err(db_err)?,
                        "startedAt": r.try_get::<i64, _>("started_at").map_err(db_err)?,
                        "completedAt": r.try_get::<Option<i64>, _>("completed_at").map_err(db_err)?,
                    });
                    if has_history && let Some(obj) = item.as_object_mut() {
                        let origin_status: String = r.try_get("origin_status").map_err(db_err)?;
                        let schema_version: i64 = r.try_get("schema_version").map_err(db_err)?;
                        let has_osv: bool = r.try_get("has_osv_snapshot").map_err(db_err)?;
                        let confirmed = origin_status == "CONFIRMED_V2";
                        let detail_allowed = confirmed && has_osv && full_access;
                        obj.insert("originStatus".into(), json!(origin_status));
                        obj.insert("schemaVersion".into(), json!(schema_version));
                        obj.insert("originConfirmed".into(), json!(confirmed));
                        obj.insert("refreshRequired".into(), json!(!confirmed));
                        obj.insert("detailAllowed".into(), json!(detail_allowed));
                        if confirmed && full_access {
                            let budget_cur = r
                                .try_get::<Option<String>, _>("currency_code")
                                .map_err(db_err)?
                                .map(|c| aifina_core::CurrencyCode::parse(&c))
                                .transpose()
                                .map_err(db_err)?
                                .unwrap_or(cur);
                            let var_money = r
                                .try_get::<Option<i64>, _>("budget_variance_minor")
                                .map_err(db_err)?
                                .map(|m| WireMoney::new(m, budget_cur));
                            obj.insert("authorId".into(), json!(r.try_get::<Option<String>, _>("actor_id").map_err(db_err)?));
                            obj.insert("intentKey".into(), json!(r.try_get::<Option<String>, _>("intent_key").map_err(db_err)?));
                            obj.insert("permissionEpoch".into(), json!(r.try_get::<Option<i64>, _>("permission_epoch").map_err(db_err)?));
                            obj.insert("policyVersion".into(), json!(r.try_get::<Option<String>, _>("policy_version").map_err(db_err)?));
                            obj.insert("periodLockEpoch".into(), json!(r.try_get::<Option<i64>, _>("period_lock_epoch").map_err(db_err)?));
                            obj.insert("budgetVersion".into(), json!(r.try_get::<Option<String>, _>("budget_version").map_err(db_err)?));
                            obj.insert("budgetVariance".into(), json!(var_money));
                            obj.insert("readinessSnapshotDigest".into(), json!(r.try_get::<Option<String>, _>("readiness_snapshot_digest").map_err(db_err)?));
                            obj.insert("outcomeKind".into(), json!(r.try_get::<Option<String>, _>("outcome_kind").map_err(db_err)?));
                            obj.insert("recordedAtMs".into(), json!(r.try_get::<Option<i64>, _>("recorded_at_ms").map_err(db_err)?));
                        }
                    }
                    Ok(item)
                })
                .collect::<Result<_, ProblemDetails>>()?;
            Ok(json!({ "runs": items }))
        }
        MonthCloseQuery::Vat170 {
            close_run_id,
            vat_period,
        } => {
            if !can_read_full_close_detail(ctx) {
                return Err(close_detail_forbidden());
            }
            let rows = sqlx::query(
                "SELECT id,close_run_id,vat_period,taxable_revenue_minor,exempt_revenue_149_minor,\
                        direct_exempt_cost_minor,allocated_ohr_exempt_minor,total_aggregate_cost_minor,\
                        exempt_cost_share_ppm,barrier_5pct_passed,mixed_pool_vat_19_minor,\
                        deductible_6802_minor,capitalized_cost_minor,posted_entry_id \
                 FROM public.tax_vat_170_proportion_snap \
                 WHERE org_id=$1 AND ($2::text IS NULL OR close_run_id=$2) \
                   AND ($3::text IS NULL OR vat_period=$3) \
                 ORDER BY created_at ASC, id ASC",
            )
            .bind(org)
            .bind(close_run_id.as_ref().map(|u| u.as_str().to_owned()))
            .bind(vat_period)
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
            let items: Vec<Value> = rows
                .iter()
                .map(|r| {
                    Ok(json!({
                        "id": r.try_get::<String, _>("id").map_err(db_err)?,
                        "closeRunId": r.try_get::<String, _>("close_run_id").map_err(db_err)?,
                        "vatPeriod": r.try_get::<String, _>("vat_period").map_err(db_err)?,
                        "taxableRevenue": WireMoney::new(r.try_get("taxable_revenue_minor").map_err(db_err)?, cur),
                        "exemptRevenue149": WireMoney::new(r.try_get("exempt_revenue_149_minor").map_err(db_err)?, cur),
                        "directExemptCost": WireMoney::new(r.try_get("direct_exempt_cost_minor").map_err(db_err)?, cur),
                        "allocatedOhrExempt": WireMoney::new(r.try_get("allocated_ohr_exempt_minor").map_err(db_err)?, cur),
                        "totalAggregateCost": WireMoney::new(r.try_get("total_aggregate_cost_minor").map_err(db_err)?, cur),
                        "exemptCostSharePpm": r.try_get::<i64, _>("exempt_cost_share_ppm").map_err(db_err)?,
                        "barrier5pctPassed": r.try_get::<bool, _>("barrier_5pct_passed").map_err(db_err)?,
                        "mixedPoolVat19": WireMoney::new(r.try_get("mixed_pool_vat_19_minor").map_err(db_err)?, cur),
                        "deductible6802": WireMoney::new(r.try_get("deductible_6802_minor").map_err(db_err)?, cur),
                        "capitalizedCost": WireMoney::new(r.try_get("capitalized_cost_minor").map_err(db_err)?, cur),
                        "postedEntryId": r.try_get::<Option<String>, _>("posted_entry_id").map_err(db_err)?,
                    }))
                })
                .collect::<Result<_, ProblemDetails>>()?;
            Ok(json!({ "snapshots": items }))
        }
        MonthCloseQuery::DeferredBalances { close_run_id } => {
            if !can_read_full_close_detail(ctx) {
                return Err(close_detail_forbidden());
            }
            let rows = sqlx::query(
                "SELECT id,pbu18_category,pbu18_origin,carrying_bu_minor,carrying_nu_minor,\
                        taxable_td_sum_minor,deductible_td_sum_minor,profit_tax_rate_num,\
                        profit_tax_rate_den,target_ona_09_minor,target_ono_77_minor,\
                        delta_ona_09_minor,delta_ono_77_minor,rate_change_remeasure_minor,posted_entry_id \
                 FROM public.tax_deferred_balance_snap \
                 WHERE org_id=$1 AND close_run_id=$2 ORDER BY pbu18_category, pbu18_origin, id",
            )
            .bind(org)
            .bind(close_run_id.as_str())
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
            let items: Vec<Value> = rows
                .iter()
                .map(|r| {
                    Ok(json!({
                        "id": r.try_get::<String, _>("id").map_err(db_err)?,
                        "pbu18Category": r.try_get::<String, _>("pbu18_category").map_err(db_err)?,
                        "pbu18Origin": r.try_get::<String, _>("pbu18_origin").map_err(db_err)?,
                        "carryingBu": WireMoney::new(r.try_get("carrying_bu_minor").map_err(db_err)?, cur),
                        "carryingNu": WireMoney::new(r.try_get("carrying_nu_minor").map_err(db_err)?, cur),
                        "taxableTdSum": WireMoney::new(r.try_get("taxable_td_sum_minor").map_err(db_err)?, cur),
                        "deductibleTdSum": WireMoney::new(r.try_get("deductible_td_sum_minor").map_err(db_err)?, cur),
                        "rateNum": r.try_get::<i64, _>("profit_tax_rate_num").map_err(db_err)?,
                        "rateDen": r.try_get::<i64, _>("profit_tax_rate_den").map_err(db_err)?,
                        "targetOna09": WireMoney::new(r.try_get("target_ona_09_minor").map_err(db_err)?, cur),
                        "targetOno77": WireMoney::new(r.try_get("target_ono_77_minor").map_err(db_err)?, cur),
                        "deltaOna09": WireMoney::new(r.try_get("delta_ona_09_minor").map_err(db_err)?, cur),
                        "deltaOno77": WireMoney::new(r.try_get("delta_ono_77_minor").map_err(db_err)?, cur),
                        "rateChangeRemeasure": WireMoney::new(r.try_get("rate_change_remeasure_minor").map_err(db_err)?, cur),
                        "postedEntryId": r.try_get::<Option<String>, _>("posted_entry_id").map_err(db_err)?,
                    }))
                })
                .collect::<Result<_, ProblemDetails>>()?;
            Ok(json!({ "balances": items }))
        }
        MonthCloseQuery::DeferredItems { close_run_id } => {
            if !can_read_full_close_detail(ctx) {
                return Err(close_detail_forbidden());
            }
            let rows = sqlx::query(
                "SELECT id,pbu18_category,pbu18_origin,object_kind,balance_nature,object_ulid,\
                        carrying_bu_minor,carrying_nu_minor,opening_td_minor,originated_td_minor,\
                        settled_td_minor,closing_td_minor,deferred_tax_minor \
                 FROM public.tax_deferred_item_snap \
                 WHERE org_id=$1 AND close_run_id=$2 ORDER BY pbu18_category, object_ulid, id",
            )
            .bind(org)
            .bind(close_run_id.as_str())
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
            let items: Vec<Value> = rows
                .iter()
                .map(|r| {
                    Ok(json!({
                        "id": r.try_get::<String, _>("id").map_err(db_err)?,
                        "pbu18Category": r.try_get::<String, _>("pbu18_category").map_err(db_err)?,
                        "pbu18Origin": r.try_get::<String, _>("pbu18_origin").map_err(db_err)?,
                        "objectKind": r.try_get::<String, _>("object_kind").map_err(db_err)?,
                        "balanceNature": r.try_get::<String, _>("balance_nature").map_err(db_err)?,
                        "objectUlid": r.try_get::<String, _>("object_ulid").map_err(db_err)?,
                        "carryingBu": WireMoney::new(r.try_get("carrying_bu_minor").map_err(db_err)?, cur),
                        "carryingNu": WireMoney::new(r.try_get("carrying_nu_minor").map_err(db_err)?, cur),
                        "openingTd": WireMoney::new(r.try_get("opening_td_minor").map_err(db_err)?, cur),
                        "originatedTd": WireMoney::new(r.try_get("originated_td_minor").map_err(db_err)?, cur),
                        "settledTd": WireMoney::new(r.try_get("settled_td_minor").map_err(db_err)?, cur),
                        "closingTd": WireMoney::new(r.try_get("closing_td_minor").map_err(db_err)?, cur),
                        "deferredTax": WireMoney::new(r.try_get("deferred_tax_minor").map_err(db_err)?, cur),
                    }))
                })
                .collect::<Result<_, ProblemDetails>>()?;
            Ok(json!({ "items": items }))
        }
    }
}
