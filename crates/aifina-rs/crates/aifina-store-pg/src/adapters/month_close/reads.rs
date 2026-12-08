//! PostgreSQL 19 named-column `SemanticQuery` readers for month-close preflight, runs, VAT 170, and PBU 18.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
use aifina_ledger::domain::month_close::period_end_date;
use aifina_ledger::domain::month_close::precheck::PrecheckAuditEngine;
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;
use aifina_ledger::ports::month_close::MonthCloseStageData;
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};

use super::db_err;

pub(crate) async fn query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    q: MonthCloseQuery,
) -> Result<Value, ProblemDetails> {
    let org = ctx.org_id.as_str();
    match q {
        MonthCloseQuery::Preflight {
            book_code,
            posting_period,
        } => {
            let end = period_end_date(&posting_period)?;
            let pol_raw: Option<String> = sqlx::query_scalar(
                "SELECT value FROM public.org_setting WHERE org_id=$1 AND key='ledger.month_close_policy'",
            )
            .bind(org)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db_err)?;
            let max_days = pol_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<PinnedMonthClosePolicy>(s).ok())
                .map_or(3, |p| p.transit_max_business_days);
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
            let sd: MonthCloseStageData = sd_raw
                .as_deref()
                .map(|s| serde_json::from_str(s).map_err(db_err))
                .transpose()?
                .unwrap_or_default();
            let rep = PrecheckAuditEngine::evaluate(&posting_period, end, max_days, &sd.precheck);
            serde_json::to_value(rep).map_err(db_err)
        }
        MonthCloseQuery::Runs {
            book_code,
            posting_period,
        } => {
            let rows = sqlx::query(
                "SELECT id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
                        input_fingerprint,superseded_run_id,precheck_36_report_jcs,\
                        pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at \
                 FROM public.fin_month_close_run \
                 WHERE org_id=$1 AND book_code=$2 AND posting_period=$3 \
                 ORDER BY started_at ASC, id ASC",
            )
            .bind(org)
            .bind(book_code.as_str())
            .bind(&posting_period)
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
            let items: Vec<Value> = rows
                .iter()
                .map(|r| {
                    Ok(json!({
                        "id": r.try_get::<String, _>("id").map_err(db_err)?,
                        "bookCode": r.try_get::<String, _>("book_code").map_err(db_err)?,
                        "postingPeriod": r.try_get::<String, _>("posting_period").map_err(db_err)?,
                        "isYearReformation": r.try_get::<bool, _>("is_year_reformation").map_err(db_err)?,
                        "licenseAdmissionEpoch": r.try_get::<i64, _>("license_admission_epoch").map_err(db_err)?,
                        "inputFingerprint": r.try_get::<String, _>("input_fingerprint").map_err(db_err)?,
                        "supersededRunId": r.try_get::<Option<String>, _>("superseded_run_id").map_err(db_err)?,
                        "precheckReportJcs": r.try_get::<String, _>("precheck_36_report_jcs").map_err(db_err)?,
                        "pbu18RoundedTermsCount": r.try_get::<i64, _>("pbu18_rounded_terms_count").map_err(db_err)?,
                        "pbu18IdentityResidualMinor": r.try_get::<i64, _>("pbu18_identity_residual_minor").map_err(db_err)?,
                        "status": r.try_get::<String, _>("status").map_err(db_err)?,
                        "startedAt": r.try_get::<i64, _>("started_at").map_err(db_err)?,
                        "completedAt": r.try_get::<Option<i64>, _>("completed_at").map_err(db_err)?,
                    }))
                })
                .collect::<Result<_, ProblemDetails>>()?;
            Ok(json!({ "runs": items }))
        }
        MonthCloseQuery::Vat170 {
            close_run_id,
            vat_period,
        } => {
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
                        "taxableRevenueMinor": r.try_get::<i64, _>("taxable_revenue_minor").map_err(db_err)?,
                        "exemptRevenue149Minor": r.try_get::<i64, _>("exempt_revenue_149_minor").map_err(db_err)?,
                        "exemptCostSharePpm": r.try_get::<i64, _>("exempt_cost_share_ppm").map_err(db_err)?,
                        "barrier5pctPassed": r.try_get::<bool, _>("barrier_5pct_passed").map_err(db_err)?,
                        "mixedPoolVat19Minor": r.try_get::<i64, _>("mixed_pool_vat_19_minor").map_err(db_err)?,
                        "deductible6802Minor": r.try_get::<i64, _>("deductible_6802_minor").map_err(db_err)?,
                        "capitalizedCostMinor": r.try_get::<i64, _>("capitalized_cost_minor").map_err(db_err)?,
                        "postedEntryId": r.try_get::<Option<String>, _>("posted_entry_id").map_err(db_err)?,
                    }))
                })
                .collect::<Result<_, ProblemDetails>>()?;
            Ok(json!({ "snapshots": items }))
        }
        MonthCloseQuery::DeferredBalances { close_run_id } => {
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
                        "taxableTdSumMinor": r.try_get::<i64, _>("taxable_td_sum_minor").map_err(db_err)?,
                        "deductibleTdSumMinor": r.try_get::<i64, _>("deductible_td_sum_minor").map_err(db_err)?,
                        "rateNum": r.try_get::<i64, _>("profit_tax_rate_num").map_err(db_err)?,
                        "rateDen": r.try_get::<i64, _>("profit_tax_rate_den").map_err(db_err)?,
                        "targetOna09Minor": r.try_get::<i64, _>("target_ona_09_minor").map_err(db_err)?,
                        "targetOno77Minor": r.try_get::<i64, _>("target_ono_77_minor").map_err(db_err)?,
                        "deltaOna09Minor": r.try_get::<i64, _>("delta_ona_09_minor").map_err(db_err)?,
                        "deltaOno77Minor": r.try_get::<i64, _>("delta_ono_77_minor").map_err(db_err)?,
                        "rateChangeRemeasureMinor": r.try_get::<i64, _>("rate_change_remeasure_minor").map_err(db_err)?,
                        "postedEntryId": r.try_get::<Option<String>, _>("posted_entry_id").map_err(db_err)?,
                    }))
                })
                .collect::<Result<_, ProblemDetails>>()?;
            Ok(json!({ "balances": items }))
        }
        MonthCloseQuery::DeferredItems { close_run_id } => {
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
                        "carryingBuMinor": r.try_get::<i64, _>("carrying_bu_minor").map_err(db_err)?,
                        "carryingNuMinor": r.try_get::<i64, _>("carrying_nu_minor").map_err(db_err)?,
                        "openingTdMinor": r.try_get::<i64, _>("opening_td_minor").map_err(db_err)?,
                        "originatedTdMinor": r.try_get::<i64, _>("originated_td_minor").map_err(db_err)?,
                        "settledTdMinor": r.try_get::<i64, _>("settled_td_minor").map_err(db_err)?,
                        "closingTdMinor": r.try_get::<i64, _>("closing_td_minor").map_err(db_err)?,
                        "deferredTaxMinor": r.try_get::<i64, _>("deferred_tax_minor").map_err(db_err)?,
                    }))
                })
                .collect::<Result<_, ProblemDetails>>()?;
            Ok(json!({ "items": items }))
        }
    }
}
